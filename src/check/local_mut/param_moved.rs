//! WJ0211 (SPEC-OWN-004): a parameter declared without `mut` is changed by the body and its value also leaves the body.
//!
//! Changing it changes the caller's variable; returning it, storing it or handing it to a callee that keeps it takes
//! the value away. The two do not go together, so the author says which is meant: `let mut s = s` as the first statement works on a copy and leaves the caller's variable alone.
//!
//! "Changed" is ADR-0002's definition, decided by the walk WJ0051 uses (`walk.rs`). "Leaves" is decided by the place
//! the value stands in and, for a call, by the mode the solver gives the callee's parameter or
//! `std/rust_core.wji` declares; a callee that only reads or only changes its argument takes nothing away. A number
//! or a bool has no such mode (it is copied): a callee takes it when its own body gives it away. An expression computed
//! from it (`n * 2`) and a local copy (`let t = n`) are reads.

use super::facts::Facts;
use super::types::{self, is_reference, strip_refs};
use super::walk::{Change, Found, Kind, Walker};
use crate::check::front::Parsed;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::parser::ast::core::{Expression, FunctionDecl, Item};
use crate::parser::{SourceLocation, Type};
use crate::type_classification::{is_option_result_payload_constructor, type_name_leaf};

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

    /// A call of a function of the program: it keeps what the solver makes its own, and a number its body gives away.
    pub(super) fn user_call_leaves(&mut self, owner: Option<&str>, name: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        let kept = self.facts.kept(owner, name).cloned().unwrap_or_default();
        let scalars = self.facts.kept_scalars(owner, name).cloned().unwrap_or_default();
        self.arguments_leave(&kept, &scalars, name, arguments);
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

/// Per function, the parameters that give a number or bool argument away. A parameter handed on to such a
/// callee is given away too, so the walk repeats until nothing is added.
pub fn kept_scalars(parsed: &[&Parsed], facts: &mut Facts) {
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
            added |= facts.add_kept_scalars(f.parent_type.as_deref(), &f.name, &gives);
        }
        if !added {
            return;
        }
    }
}

/// A callee does not keep a parameter its body changes and shows no place for: the change is the caller's
/// (SPEC-OWN-004), whatever mode the solver settled on. Repeats, because a caller's own parameter may then stay too.
pub fn lent_parameters(parsed: &[&Parsed], facts: &mut Facts) {
    let mut decls = Vec::new();
    parsed.iter().for_each(|p| functions(&p.program.items, &mut decls));
    loop {
        let mut cleared = false;
        for f in &decls {
            let owner = f.parent_type.as_deref();
            if !facts.kept(owner, &f.name).is_some_and(|k| k.contains(&true)) {
                continue;
            }
            let mut w = Walker::new(facts).watching_parameters();
            w.function(f);
            let stays = |name: &str| w.uses.iter().any(|(id, u)| w.bindings[*id].name == name && u.changed.is_some() && u.leaves.is_none());
            let values = f.parameters.iter().filter(|p| p.name != "self");
            let lent: Vec<bool> = values.map(|p| stays(&p.name)).collect();
            cleared |= facts.clear_kept(owner, &f.name, &lent);
        }
        if !cleared {
            return;
        }
    }
}

/// `WJ0211` diagnostics of every file. A refused parameter is not lent: its caller's variable needs no `mut`.
pub fn run(parsed: &[&Parsed], facts: &mut Facts, out: &mut Vec<Diagnostic>) {
    let mut refused: Vec<(Option<String>, String, usize)> = Vec::new();
    for p in parsed.iter().filter(|p| !facts.unanalyzed.contains(&p.file)) {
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
            let names: Vec<&str> = moved.iter().map(|(i, _)| f.parameters[*i].name.as_str()).collect();
            let spans = p.parser.span_snapshot();
            let mut fix = spans.param(&f.parameters, f.parameters.len() - 1).and_then(|s| local_copies(&ix, s.byte_end, &names));
            let receiver = usize::from(f.parameters.first().is_some_and(|p| p.name == "self"));
            for (i, u) in &moved {
                refused.push((f.parent_type.clone(), f.name.clone(), i - receiver));
                let declared = spans.param(&f.parameters, *i).map(|s| ix.span(s.byte_start, s.byte_end));
                // one fix makes every copy of the function
                out.extend(diagnostic(&f.parameters[*i].name, &f.name, u, declared, fix.take(), &ix));
            }
        }
    }
    refused.iter().for_each(|(owner, name, i)| facts.not_lent(owner.as_deref(), name, *i));
}

/// Insert `let mut name = name` for each name as the first statements of the body that follows the parameter list.
fn local_copies(ix: &SourceIndex<'_>, after_last_param: usize, names: &[&str]) -> Option<Fix> {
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
        applicability: Applicability::MachineApplicable,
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

fn diagnostic(name: &str, function: &str, u: &Use, declared: Option<Span>, fix: Option<Fix>, ix: &SourceIndex<'_>) -> Option<Diagnostic> {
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
        d = d.with_secondary(s.with_label("declared `edit`: a change is the caller's"));
    }
    if let Some(span) = loc.word(left_at, name) {
        d = d.with_secondary(span.with_label("its value leaves the function here"));
    }
    d = d
        .with_help(format!("work on a local copy: make `let mut {name} = {name}` the first statement of `{function}`; the caller's variable then stays as it was"))
        .with_note("an `edit` parameter is the caller's variable (SPEC-OWN-004), so its value cannot also be taken away; `wj fix` adds the local copy, and the parameter then needs no `edit`");
    Some(match fix {
        Some(f) => d.with_fix(f),
        None => d,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `last` changes nothing in a pass; `first` still needs the pass after the one that cleared `second`.
    #[test]
    fn lending_is_settled_whatever_the_order() {
        let text = "fn first(s: string) {\n    s = s + \"a\"\n    second(s)\n}\nfn second(s: string) {\n    s = s + \"b\"\n}\nfn last(s: string) -> string {\n    s\n}\n";
        let parsed = crate::check::front::parse("t.wj", text, &mut Vec::new()).unwrap();
        let mut facts = Facts::default();
        for name in ["first", "second", "last"] {
            facts.kept.insert((None, name.to_string()), Some(vec![true]));
        }
        lent_parameters(&[&parsed], &mut facts);
        let kept = |name| facts.kept(None, name).unwrap()[0];
        assert_eq!((kept("first"), kept("second"), kept("last")), (false, false, true));
    }
}
