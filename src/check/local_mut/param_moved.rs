//! WJ0211 (SPEC-OWN-004): a parameter, declared `edit` or not, is changed by the body and its value also leaves the body.
//!
//! An `edit` parameter is the caller's variable; returning it, storing it or handing it to a callee that keeps it takes
//! the value away. The two do not go together, so the author says which is meant: `let mut s = s` as the first statement
//! works on a copy and leaves the caller's variable alone, and the parameter then needs no `edit`. Handing it on as
//! `edit` takes nothing away. A changed parameter without `edit` is WJ0218's too; where its value also leaves, this
//! check speaks for both.
//!
//! "Changed" is ADR-0002's definition, decided by the walk WJ0051 uses (`walk.rs`). "Leaves" is decided by the place
//! the value stands in. A callee takes its argument when its own body gives the parameter away and, for a value that
//! has a mode, the solver makes the parameter the callee's own; for a core method, `std/rust_core.wji` declares it. A
//! callee that only reads or only changes its argument takes nothing away, whatever mode the solver settled on. An
//! expression computed from a number (`n * 2`) and a local copy of it (`let t = n`) are reads.

use super::facts::Facts;
use super::types::{self, is_reference, strip_refs};
use super::walk::{Change, Found, Kind, Walker};
use crate::check::front::Parsed;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::parser::ast::core::{Expression, FunctionDecl, Item};
use crate::parser::edit_marker::is_edit_parameter;
use crate::parser::{SourceLocation, Type};
use crate::type_classification::{is_option_result_payload_constructor, type_name_leaf};
use std::collections::HashSet;

/// The registry code.
pub const CODE: &str = "WJ0211";

/// How a parameter's value leaves the body.
#[derive(Debug, Clone)]
pub enum Leaves {
    Returned,
    Stored,
    /// The value of a local.
    Bound,
    /// Named inside a closure or a task.
    Captured,
    Passed(String),
}

/// One parameter: where it is first changed, and where its value first leaves the body.
#[derive(Debug, Clone, Default)]
pub struct Use {
    pub changed: Option<Found>,
    pub leaves: Option<(Leaves, SourceLocation)>,
}

impl Walker<'_> {
    /// Record how every parameter of the functions walked is used.
    pub fn watching_parameters(mut self) -> Self {
        self.watch_parameters = true;
        self
    }

    /// Walk `e`, whose value goes `how`: of a block that is its last expression.
    pub(super) fn value(&mut self, e: &Expression<'_>, how: Leaves) {
        match e {
            Expression::Block { statements, .. } => self.block(statements, Some(how)),
            _ => {
                self.values.expect_by_value(e);
                self.expr(e);
                self.leaves(e, how);
            }
        }
    }

    /// Walk a closure or a task: every parameter of the function it names, it captures.
    pub(super) fn capturing(&mut self, body: &Expression<'_>) {
        let before = std::mem::replace(&mut self.captures, true);
        self.expr(body);
        self.captures = before;
    }

    /// `name` is read or written here.
    pub(super) fn named(&mut self, e: &Expression<'_>, name: &str, location: &SourceLocation) {
        self.function_value(e, name, location);
        self.captured(name, location);
    }

    pub(super) fn captured(&mut self, name: &str, location: &SourceLocation) {
        if self.captures {
            self.left(name, location, Leaves::Captured);
        }
    }

    /// `e`, if it is a watched parameter, leaves the body here.
    pub(super) fn leaves(&mut self, e: &Expression<'_>, how: Leaves) {
        if let Expression::Identifier { name, location } = e {
            self.left(name, location, how);
        }
    }

    fn left(&mut self, name: &str, location: &SourceLocation, how: Leaves) {
        let Some(id) = self.lookup(name).filter(|&i| self.bindings[i].kind == Kind::Parameter) else { return };
        // a local of a number is a copy that stays in the body; a closure over any other value may only read it
        let scalar = self.is_scalar(id);
        if matches!(how, Leaves::Bound) && scalar || matches!(how, Leaves::Captured) && !scalar {
            return;
        }
        let at = self.written_at(location);
        self.uses.entry(id).or_default().leaves.get_or_insert((how, at));
    }

    fn is_scalar(&self, id: usize) -> bool {
        self.bindings[id].ty.as_ref().is_some_and(super::facts::is_copy_scalar)
    }

    /// Arguments of a call: one the callee keeps leaves. `scalars`: the same, for a number or a bool.
    pub(super) fn arguments_leave(&mut self, kept: &[bool], scalars: &[bool], callee: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        for (i, (_, a)) in arguments.iter().enumerate() {
            let Expression::Identifier { name, .. } = a else { continue };
            let Some(id) = self.lookup(name) else { continue };
            let keeps = if self.is_scalar(id) { scalars } else { kept };
            if keeps.get(i) == Some(&true) {
                self.leaves(a, Leaves::Passed(callee.to_string()));
            }
        }
    }

    /// A call of a function of the program: it keeps an argument its body gives away, when the argument is a number
    /// (which has no mode) or the solver makes the parameter the callee's own.
    pub(super) fn user_call_leaves(
        &mut self,
        owner: Option<&str>,
        name: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) {
        let given = self
            .facts
            .given_away(owner, name)
            .cloned()
            .unwrap_or_default();
        let own = self.facts.kept(owner, name).map_or(&[][..], Vec::as_slice);
        let kept: Vec<bool> = own
            .iter()
            .zip(&given)
            .map(|(own, given)| *own && *given)
            .collect();
        self.arguments_leave(&kept, &given, name, arguments);
    }

    /// Which numbers a core method keeps: those it declares as a type parameter of a receiver that holds values
    /// (`Vec<T>::push(T)`). A concrete formal (`Vec<T>::truncate(usize)`) or an operand (`int::min`) is only read.
    pub(super) fn core_keeps_scalar(&self, recv: &Type, method: &str) -> Vec<bool> {
        let Some(core) = self.facts.core.as_ref().filter(|_| !super::facts::is_copy_scalar(strip_refs(recv))) else { return Vec::new() };
        let Some(name) = crate::typing::core_surface::surface_type_name(recv) else { return Vec::new() };
        core.declared(name, method).map(|(generics, _, params, _)| keeps_generic(&generics, &params)).unwrap_or_default()
    }

    /// A call by name: a constructor stores its arguments, a function keeps some of them.
    pub(super) fn call_leaves(&mut self, name: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        let (owner, f) = types::path_call(self.facts, name);
        let leaf = type_name_leaf(name);
        let variant = owner.is_some_and(|o| self.facts.variants.get(type_name_leaf(o)).is_some_and(|vs| vs.contains_key(leaf)));
        if variant || is_option_result_payload_constructor(leaf) || self.facts.types.contains(leaf) {
            for (_, a) in arguments {
                self.values.expect_by_value(a);
                self.leaves(a, Leaves::Stored);
            }
        } else {
            self.user_call_leaves(owner, f, arguments);
        }
    }

    /// The parameters of `decl` (by position) that are changed and leave: the last walk of it.
    fn moved_parameters(&self, decl: &FunctionDecl<'_>) -> Vec<(usize, Use)> {
        let mut out: Vec<(usize, Use)> = Vec::new();
        for (id, u) in &self.uses {
            let Some(i) = decl.parameters.iter().position(|p| p.name == self.bindings[*id].name) else { continue };
            if u.changed.is_some() && u.leaves.is_some() {
                out.push((i, u.clone()));
            }
        }
        out.sort_by_key(|(i, _)| *i);
        out
    }
}

fn functions<'p>(items: &'p [Item<'static>], out: &mut Vec<&'p FunctionDecl<'static>>) {
    for item in items {
        match item {
            Item::Function { decl, .. } => out.push(decl),
            Item::Impl { block, .. } => out.extend(&block.functions),
            Item::Mod { items, .. } => functions(items, out),
            _ => {}
        }
    }
}

/// Which formals are a type parameter taken by value.
fn keeps_generic(generics: &[String], params: &[Type]) -> Vec<bool> {
    params.iter().map(|t| !is_reference(t) && matches!(t, Type::Generic(n) | Type::Custom(n) if generics.contains(n))).collect()
}

/// Per function, the parameters whose value its body gives away. A parameter handed on to such a callee is given away
/// too, so the walk repeats until nothing is added.
pub fn given_away(parsed: &[&Parsed], facts: &mut Facts) {
    let mut decls = Vec::new();
    parsed.iter().for_each(|p| functions(&p.program.items, &mut decls));
    loop {
        let mut added = false;
        for f in &decls {
            let mut w = Walker::new(facts).watching_parameters();
            w.function(f);
            let values = f.parameters.iter().filter(|p| p.name != "self");
            let gives: Vec<bool> = values
                .map(|p| w.uses.iter().any(|(id, u)| u.leaves.is_some() && w.bindings[*id].name == p.name))
                .collect();
            added |= facts.add_given_away(f.parent_type.as_deref(), &f.name, &gives);
        }
        if !added {
            return;
        }
    }
}

/// Why a refused parameter keeps its `edit` when the copy is made: something else declares it too.
#[derive(Clone, Copy)]
enum Keeps {
    /// The function implements a trait's method.
    Trait,
    /// The function is used as a value, whose type says `edit`.
    Value,
}

/// How a refused parameter is declared, for the words of its diagnostic.
struct Marker {
    edit: bool,
    keeps: Option<Keeps>,
    /// This parameter or another refused one of the function says `edit`, so `wj fix` leaves the rewrite to the author.
    suggested: bool,
    scalar: bool,
}

/// `WJ0211` diagnostics of every file. A refused parameter is not lent: its caller's variable needs no `mut`.
pub fn run(parsed: &[&Parsed], facts: &mut Facts, out: &mut Vec<Diagnostic>) {
    let mut refused: Vec<(Option<String>, String, usize)> = Vec::new();
    let mut values: Option<HashSet<String>> = None;
    for p in parsed
        .iter()
        .filter(|p| !facts.unanalyzed.contains(&p.file))
    {
        let mut decls = Vec::new();
        functions(&p.program.items, &mut decls);
        let ix = SourceIndex::new(p.file.clone(), &p.text);
        for f in decls {
            let mut w = Walker::new(facts).with_loop_mut(p.parser.loop_mut_bindings()).watching_parameters();
            w.function(f);
            let moved = w.moved_parameters(f);
            if moved.is_empty() {
                continue;
            }
            let keeps = if f.impl_trait.is_some() {
                Some(Keeps::Trait)
            } else {
                let values =
                    values.get_or_insert_with(|| super::fn_value::used_as_values(parsed, facts));
                values.contains(&f.name).then_some(Keeps::Value)
            };
            let names: Vec<&str> = moved
                .iter()
                .map(|(i, _)| f.parameters[*i].name.as_str())
                .collect();
            let spans = p.parser.span_snapshot();
            // Where the author wrote `edit`, the caller's variable stops changing with the copy: that is the author's call.
            let suggested = moved
                .iter()
                .any(|(i, _)| is_edit_parameter(&f.parameters[*i]));
            let applicability = if suggested {
                Applicability::MaybeIncorrect
            } else {
                Applicability::MachineApplicable
            };
            let mut fix = spans
                .param(&f.parameters, f.parameters.len() - 1)
                .and_then(|s| local_copies(&ix, s.byte_end, &names, applicability));
            let receiver = usize::from(f.parameters.first().is_some_and(|p| p.name == "self"));
            for (i, _) in &moved {
                let marked = is_edit_parameter(&f.parameters[*i]);
                if marked && keeps.is_some() {
                    continue; // the calls still lend their variable
                }
                refused.push((f.parent_type.clone(), f.name.clone(), i - receiver));
                if let Some(fix) = fix.as_mut().filter(|_| marked) {
                    fix.edits.extend(
                        spans
                            .param(&f.parameters, *i)
                            .and_then(|s| drop_marker(&ix, s.byte_start)),
                    );
                }
            }
            for (i, u) in &moved {
                let param = &f.parameters[*i];
                let declared = spans
                    .param(&f.parameters, *i)
                    .map(|s| ix.span(s.byte_start, s.byte_end));
                let marker = Marker {
                    edit: is_edit_parameter(param),
                    keeps,
                    suggested,
                    scalar: super::facts::is_copy_scalar(&param.type_),
                };
                // one fix makes every copy of the function
                out.extend(diagnostic(
                    &param.name,
                    &f.name,
                    u,
                    declared,
                    fix.take(),
                    &ix,
                    &marker,
                ));
            }
        }
    }
    refused.iter().for_each(|(owner, name, i)| facts.not_lent(owner.as_deref(), name, *i));
}

/// The edit that drops the word `edit` (and the blanks after it) from the parameter that starts at `start`.
fn drop_marker(ix: &SourceIndex<'_>, start: usize) -> Option<Edit> {
    let rest = ix.text()[start..].strip_prefix("edit")?;
    let blanks = rest.len() - rest.trim_start().len();
    Some(Edit {
        span: ix.span(start, start + "edit".len() + blanks),
        replacement: String::new(),
    })
}

/// Insert `let mut name = name` for each name as the first statements of the body that follows the parameter list.
fn local_copies(
    ix: &SourceIndex<'_>,
    after_last_param: usize,
    names: &[&str],
    applicability: Applicability,
) -> Option<Fix> {
    let text = ix.text();
    let masked = crate::check::locate::masked_ranges(text);
    let open = (after_last_param..text.len()).find(|&i| text.as_bytes()[i] == b'{' && !masked.iter().any(|&(s, e)| i >= s && i < e))? + 1;
    let line = text[..open].rfind('\n').map_or(0, |n| n + 1);
    let outer: String = text[line..open].chars().take_while(|c| c.is_whitespace()).collect();
    let rest = &text[open..];
    let first = rest.find(|c: char| !c.is_whitespace())?;
    let (indent, end) = match rest[..first].rfind('\n') {
        Some(n) => (rest[n + 1..first].to_string(), String::new()),
        // the body starts on the opening line
        None => (format!("{outer}    "), format!("\n{outer}   ")),
    };
    let copies: String = names.iter().map(|n| format!("\n{indent}let mut {n} = {n}")).collect();
    Some(Fix {
        description: format!("work on a local copy of {}", names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")),
        applicability,
        edits: vec![Edit { span: ix.span(open, open), replacement: copies + &end }],
    })
}

fn change_label(name: &str, f: &Found) -> String {
    let what = match &f.change {
        Change::Assign { .. } => format!("`{name}` is assigned here"),
        Change::Field => format!("a field of `{name}` is assigned here"),
        Change::Element => format!("an element of `{name}` is assigned here"),
        Change::Method(m) => format!("`{m}` changes `{name}` here"),
        Change::Argument(c) => format!("`{c}` changes `{name}` here"),
        Change::LendMut => format!("`{name}` is lent for change here"),
    };
    if f.in_closure {
        format!("{what} (inside a closure)")
    } else {
        what
    }
}

fn diagnostic(
    name: &str,
    function: &str,
    u: &Use,
    declared: Option<Span>,
    fix: Option<Fix>,
    ix: &SourceIndex<'_>,
    marker: &Marker,
) -> Option<Diagnostic> {
    let loc = crate::check::locate::Locator::new(ix);
    let changed = u.changed.as_ref()?;
    let at = loc.word(&changed.at, name)?.with_label(change_label(name, changed));
    let (leaves, left_at) = u.leaves.as_ref()?;
    let how = match leaves {
        Leaves::Returned => "also returned".to_string(),
        Leaves::Captured => "also captured by a closure".to_string(),
        Leaves::Stored | Leaves::Bound => "also stored".to_string(),
        Leaves::Passed(c) => format!("also given away to `{c}`"),
    };
    let mut d = Diagnostic::error(CODE, format!("parameter `{name}` is changed and {how}")).at(at);
    if let Some(s) = declared {
        d = d.with_secondary(s.with_label(if marker.edit {
            "declared `edit`: a change is the caller's"
        } else {
            "a change of a parameter is the caller's"
        }));
    }
    if let Some(span) = loc.word(left_at, name) {
        d = d.with_secondary(span.with_label("its value leaves the function here"));
    }
    let drops = marker.edit && marker.keeps.is_none();
    let mut help = format!(
        "work on a local copy: {}make `let mut {name} = {name}` the first statement of `{function}`; the caller's variable then stays as it was",
        if drops { "drop `edit` and " } else { "" }
    );
    if marker.edit {
        // the author asked for the caller's variable to change: the other way to keep that
        let copy = if marker.scalar {
            format!("`let out = {name}`, then `out`")
        } else {
            format!("`{name}.clone()`")
        };
        help.push_str(&format!(
            ". To change the caller's variable too, keep `edit` and give away a copy ({copy})"
        ));
    }
    let fixed = match (marker.edit, marker.keeps) {
        (false, _) if marker.suggested => "suggested, not applied by `wj fix`, because the function is also refused for an `edit` parameter: add the local copy",
        (false, _) => "`wj fix` adds the local copy, and the parameter then needs no `edit`",
        (true, None) => "suggested, not applied by `wj fix`, because the caller's variable would stop changing: add the local copy and drop `edit` from the parameter and its calls",
        (true, Some(Keeps::Trait)) => "suggested, not applied by `wj fix`, because the caller's variable would stop changing: add the local copy and keep `edit`, which the trait's method declares too",
        (true, Some(Keeps::Value)) => "suggested, not applied by `wj fix`, because the caller's variable would stop changing: add the local copy and keep `edit`, because the function is also used as a value and its type says `edit`",
    };
    d = d
        .with_help(help)
        .with_note(format!("an `edit` parameter is the caller's variable (SPEC-OWN-004), so its value cannot also be taken away; {fixed}"));
    Some(match fix {
        Some(f) => d.with_fix(f),
        None => d,
    })
}
