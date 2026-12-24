//! WJ0003 (rustc E0308): an `if` without `else` or a loop body that ends with a value (D187).
//!
//! Such a block gives nothing, so the value is lost. It may have been meant as the function's result
//! (`if n == 1 { match kind { .. } }`), or the call may have been made for what it does (`seen.insert(x)`). The program
//! says which: `return ..` or `let _ = ..`. A value ended with `;` is discarded on purpose and is accepted.
//!
//! The walk (`walk.rs`) follows the last statement of each such block to the values it can end with, through
//! `if`/`else`, `match` and `if let`, and types them from declarations. A call whose result no declaration gives is not
//! reported. Where the edits go is read from the source text ([`Source`]): the AST records where a statement ends.

use super::facts::Facts;
use super::types::{self, path_call, strip_refs};
use super::walk::Walker;
use crate::check::front::Parsed;
use crate::check::locate::masked_ranges;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex};
use crate::parser::ast::core::{Expression, Item, MatchArm, Pattern, Statement};
use crate::parser::{BinaryOp, Literal, SourceLocation, Type};
use std::collections::{HashMap, HashSet};

/// The registry code.
pub const CODE: &str = "WJ0003";

/// The block that ends with the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    If,
    /// An `if let` without `else`, or a `match` with the same arms: the source text tells them apart.
    IfLet,
    Loop,
    /// `while let`, a loop around a `match` that is not written in the program.
    WhileLet,
}

/// Where a block's last statement is: the ends of the statement before it (when there is one) and of its own.
#[derive(Debug, Clone, Default)]
pub struct At {
    before: SourceLocation,
    end: SourceLocation,
}

#[derive(Debug, Clone, PartialEq)]
enum Ends {
    /// A value, and its type when declarations give it.
    Value(Option<Type>),
    Nothing,
    /// `return`, `break`, `panic(..)`: the block does not end here.
    Never,
    Unknown,
}

#[derive(Debug, Clone)]
struct Leaf {
    ends: Ends,
    /// The statement, or the body of an arm without braces (its number in the `match`).
    at: At,
    arm: Option<usize>,
    /// The path of a called function: what the file's imports make of it is only known with the file.
    path: Option<String>,
}

/// One block that gives nothing, and what its last statement can end with.
#[derive(Debug, Clone)]
pub struct Tail {
    place: Place,
    at: At,
    leaves: Vec<Leaf>,
    /// The declared result of the function a `return` here would leave.
    returns: Option<Type>,
}

/// What the block walked next is: one that gives nothing, or a branch of the last statement of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    Block(Place),
    Branch(usize),
}

impl Walker<'_> {
    /// The last statement of a block starts: which tail it belongs to.
    pub(super) fn enter_last(&mut self, dropped: Option<Dropped>, stmts: &[&Statement<'_>]) -> Option<usize> {
        let last = stmts.last();
        let at = At {
            before: stmts.len().checked_sub(2).and_then(|i| stmts[i].location()),
            end: last.and_then(|s| s.location()),
        };
        let tail = match dropped? {
            Dropped::Branch(t) => t,
            Dropped::Block(place) => {
                let returns = self.returns.clone().filter(|_| !self.captures);
                self.tails.push(Tail { place, at: at.clone(), leaves: Vec::new(), returns });
                self.tails.len() - 1
            }
        };
        let ends = match last {
            Some(Statement::Expression { .. } | Statement::Match { .. }) | Some(Statement::If { else_block: Some(_), .. }) => {
                self.last_at = at;
                return Some(tail);
            }
            Some(Statement::Return { .. } | Statement::Break { .. } | Statement::Continue { .. }) => Ends::Never,
            _ => Ends::Nothing,
        };
        self.tails[tail].leaves.push(Leaf { ends, at, arm: None, path: None });
        None
    }

    /// An `if let` without `else` that is not itself the end of such a block.
    pub(super) fn if_let(&mut self, s: &Statement<'_>) -> Option<Dropped> {
        let Statement::Match { arms, location, .. } = s else { return None };
        is_if_let(arms).then(|| {
            let returns = self.returns.clone().filter(|_| !self.captures);
            self.tails.push(Tail { place: Place::IfLet, at: At { before: self.before.clone(), end: location.clone() }, leaves: Vec::new(), returns });
            Dropped::Branch(self.tails.len() - 1)
        })
    }

    /// The expression a tail ends with, as a statement or as the body of the `arm`th arm.
    pub(super) fn leaf(&mut self, tail: Option<usize>, at: &At, arm: Option<usize>, e: &Expression<'_>) {
        let Some(tail) = tail else { return };
        let ends = self.ends_with(e);
        let path = match e {
            Expression::Call { function: Expression::Identifier { name, .. }, .. } => Some(name.clone()),
            _ => None,
        };
        self.tails[tail].leaves.push(Leaf { ends, at: at.clone(), arm, path });
    }

    fn ends_with(&self, e: &Expression<'_>) -> Ends {
        let unit = |t: &Type| matches!(t, Type::Tuple(ts) if ts.is_empty());
        let declared = |ret: Option<Type>| match ret {
            Some(t) if unit(&t) => Ends::Nothing,
            Some(t) if t == Type::Custom("!".to_string()) => Ends::Never,
            Some(t) => Ends::Value(Some(t)),
            None => Ends::Nothing,
        };
        let typed = || types::type_of(self.facts, self, e).map_or(Ends::Unknown, |t| declared(Some(t)));
        match e {
            Expression::Call { function: Expression::Identifier { name, .. }, .. } => {
                if types::Env::binding_type(self, name).is_some() {
                    return Ends::Unknown;
                }
                match name.as_str() {
                    "Ok" | "Err" => return Ends::Value(Some(Type::Result(Box::new(Type::Infer), Box::new(Type::Infer)))),
                    "Some" => return typed(),
                    "panic" | "unreachable" | "todo" | "unimplemented" => return Ends::Never,
                    _ => {}
                }
                match path_call(self.facts, name) {
                    (Some(owner), f) => self.facts.method(owner, f).map_or_else(typed, |c| declared(c.ret.clone())),
                    (None, _) => self.facts.function(name).map_or(Ends::Unknown, |c| declared(c.ret.clone())),
                }
            }
            Expression::MethodCall { object, method, type_args, .. } => {
                let Some(recv) = types::type_of(self.facts, self, object) else { return typed() };
                if let Some(c) = self.method_owner(&recv, method).and_then(|o| self.facts.method(&o, method)) {
                    return declared(c.ret.clone());
                }
                match self.facts.core.as_ref().and_then(|core| core.method_signature(strip_refs(&recv), method, type_args.as_deref().unwrap_or(&[]))) {
                    Some(sig) if sig.ret.is_none() => Ends::Nothing,
                    Some(sig) if matches!(sig.ret, Some(Type::Generic(_))) => Ends::Value(None),
                    _ => typed(),
                }
            }
            Expression::Tuple { elements, .. } if elements.is_empty() => Ends::Nothing,
            // `"a ${b}"`
            Expression::MacroInvocation { name, .. } if name == "format" => Ends::Value(Some(Type::String)),
            Expression::Literal { .. }
            | Expression::Binary { .. }
            | Expression::StructLiteral { .. }
            | Expression::MapLiteral { .. }
            | Expression::Range { .. }
            | Expression::Closure { .. }
            | Expression::Cast { .. }
            | Expression::Tuple { .. }
            | Expression::Array { .. } => Ends::Value(self.value_type(e)),
            Expression::Unary { .. } | Expression::Identifier { .. } | Expression::FieldAccess { .. } | Expression::Index { .. } | Expression::TryOp { .. } => typed(),
            _ => Ends::Unknown,
        }
    }

    fn value_type(&self, e: &Expression<'_>) -> Option<Type> {
        match e {
            // a plain number fits any number type
            Expression::Literal { value: Literal::Int(_) | Literal::Float(_), .. } => Some(Type::Infer),
            Expression::Binary { op, left, right, .. } => match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                    [left, right].into_iter().filter_map(|x| self.value_type(x)).max_by_key(|t| *t != Type::Infer)
                }
                BinaryOp::Shl | BinaryOp::Shr => self.value_type(left),
                _ => Some(Type::Bool),
            },
            _ => types::type_of(self.facts, self, e).map(|t| strip_refs(&t).clone()),
        }
    }
}

/// `if let P = v { .. }` as the parser writes it: a second arm `_ => {}`.
fn is_if_let(arms: &[MatchArm<'_>]) -> bool {
    matches!(arms, [_, MatchArm { pattern: Pattern::Wildcard, guard: None, body: Expression::Block { statements, .. } }] if statements.is_empty())
}

/// `while let` is written as a loop around a `match` whose second arm is `_ => { break }`.
pub fn loop_place(body: &[&Statement<'_>]) -> Place {
    match body {
        [Statement::Match { arms, .. }] => match arms.as_slice() {
            [_, MatchArm { pattern: Pattern::Wildcard, body: Expression::Block { statements, .. }, .. }] if matches!(statements.as_slice(), [Statement::Break { value: None, .. }]) => Place::WhileLet,
            _ => Place::Loop,
        },
        _ => Place::Loop,
    }
}

/// WJ0003 for every tail of the program's functions (`walked`: per file, what the walk found) and of the default
/// methods of its traits.
pub fn run(p: &Parsed, facts: &Facts, mut tails: Vec<Tail>, out: &mut Vec<Diagnostic>) {
    let mut w = Walker::new(facts);
    trait_bodies(&p.program.items, &mut w);
    tails.append(&mut w.tails);
    if tails.is_empty() {
        return;
    }
    let ix = SourceIndex::new(p.file.clone(), &p.text);
    let source = Source { text: &p.text, masked: masked_ranges(&p.text), ix: &ix };
    let names = Names::of(&p.program.items);
    for t in &mut tails {
        t.leaves.iter_mut().for_each(|l| names.settle(l));
        source.judge(t, out);
    }
}

fn trait_bodies(items: &[Item<'static>], w: &mut Walker<'_>) {
    for item in items {
        match item {
            Item::Trait { decl, .. } => {
                for m in &decl.methods {
                    if let Some(body) = &m.body {
                        w.returns = m.return_type.clone();
                        w.body(&m.parameters, body);
                    }
                }
            }
            Item::Mod { items, .. } => trait_bodies(items, w),
            _ => {}
        }
    }
}

/// What a function path means in one file: a std module's function, another package's, or the program's own.
struct Names {
    std: HashMap<String, String>,
    foreign: HashSet<String>,
    declared: crate::check::semantic::Declared,
}

impl Names {
    fn of(items: &[Item<'_>]) -> Self {
        let std = crate::check::std_calls::std_imports(items);
        let declared = crate::check::semantic::Declared::load(std.values().map(String::as_str));
        Self { std, foreign: crate::check::semantic::FileNames::collect(items).foreign, declared }
    }

    fn settle(&self, l: &mut Leaf) {
        let Some(path) = &l.path else { return };
        let head = path.split("::").next().unwrap_or(path);
        if self.foreign.contains(head) {
            l.ends = Ends::Unknown;
        } else if let Some((module, function)) = path.split_once("::").and_then(|(m, f)| Some((self.std.get(m)?, f))) {
            l.ends = match self.declared.std_return(module, function) {
                Some(t) => Ends::Value(Some(t.clone())),
                None => Ends::Unknown,
            };
        }
    }
}

/// The text of one file, for the places the AST does not record.
struct Source<'a> {
    text: &'a str,
    masked: Vec<(usize, usize)>,
    ix: &'a SourceIndex<'a>,
}

/// The text of a value: its bytes, and whether it is the body of a match arm written without braces.
#[derive(Debug, Clone, Copy)]
struct Written {
    start: usize,
    end: usize,
    bare_arm: bool,
    /// Ended with `;`: discarded on purpose.
    discarded: bool,
}

impl Source<'_> {
    fn judge(&self, t: &Tail, out: &mut Vec<Diagnostic>) {
        let Some(whole) = self.statement(&t.at) else { return };
        if whole.discarded || (t.place == Place::IfLet && !self.starts_with(whole.start, "if")) {
            return;
        }
        let values: Vec<(&Leaf, Written)> = t
            .leaves
            .iter()
            .filter(|l| matches!(l.ends, Ends::Value(_)))
            .filter_map(|l| Some((l, l.arm.map_or_else(|| self.statement(&l.at), |n| self.arm(&l.at, n))?)))
            .filter(|(_, w)| !w.discarded)
            .collect();
        let Some((Leaf { ends: Ends::Value(first), .. }, _)) = values.first() else { return };
        // every arm of a `match` gives a value of one type: the `match` is the value
        let one = values.iter().all(|(l, _)| matches!(&l.ends, Ends::Value(t) if fits(t.as_ref(), first.as_ref())));
        let others = t.leaves.iter().filter(|l| l.ends != Ends::Never).count() > values.len();
        if t.place != Place::WhileLet && values.len() > 1 && one && !others && self.starts_with(whole.start, "match") {
            let ty = values.iter().find_map(|(l, _)| match &l.ends {
                Ends::Value(Some(t)) if *t != Type::Infer => Some(t),
                _ => None,
            });
            out.push(self.diagnostic(t, ty.or(first.as_ref()), whole));
            return;
        }
        for (l, w) in values {
            if let Ends::Value(ty) = &l.ends {
                out.push(self.diagnostic(t, ty.as_ref(), w));
            }
        }
    }

    fn diagnostic(&self, t: &Tail, ty: Option<&Type>, w: Written) -> Diagnostic {
        let block = if matches!(t.place, Place::If | Place::IfLet) { "an `if` without `else`" } else { "a loop body" };
        let line = self.text[w.start..w.end].lines().next().unwrap_or("").trim_end();
        let shown = if line.len() == w.end - w.start && line.chars().count() <= 60 { line.to_string() } else { format!("{} ..", line.split(' ').next().unwrap_or("")) };
        let failure = matches!(ty, Some(Type::Result(..)));
        let leaves = t.returns.as_ref().is_some_and(|r| ty.is_some() && fits(ty, Some(r)));
        let discard = if w.bare_arm { format!("{{ let _ = {shown} }}") } else { format!("let _ = {shown}") };
        let mut d = Diagnostic::error(CODE, format!("mismatched types: {block} ends with a value, and nothing uses it"))
            .at(self.ix.span(w.start, w.start + line.len()).with_label("this value is lost"))
            .with_note("such a block gives nothing: the program says whether the value is thrown away or leaves the function")
            .with_help(format!("to discard it, write `{discard}`"));
        if leaves {
            d = d.with_help(format!("to leave the function with it, write `return {shown}`"));
        }
        if failure {
            d = d.with_help("it can hold an error: pass that on with `?` or handle it, unless it does not matter");
        }
        // which of two rewrites is meant, and whether an error matters, is the author's to say
        let applicability = if leaves || failure { Applicability::MaybeIncorrect } else { Applicability::MachineApplicable };
        let insert = |at: usize, text: &str| Edit { span: self.ix.span(at, at), replacement: text.to_string() };
        let edits = if w.bare_arm { vec![insert(w.start, "{ let _ = "), insert(w.end, " }")] } else { vec![insert(w.start, "let _ = ")] };
        d = d.with_fix(Fix { description: "discard the value".to_string(), applicability, edits });
        if leaves {
            d = d.with_fix(Fix { description: "return the value".to_string(), applicability, edits: vec![insert(w.start, "return ")] });
        }
        d
    }

    /// The text of a block's last statement.
    fn statement(&self, at: &At) -> Option<Written> {
        let end = at.end.as_ref().map(|l| self.ix.offset(l.line, l.column))?;
        let (end, before) = self.back(end);
        let after = self.forward(end);
        let discarded = before || self.text[after..].starts_with(';');
        let (start, bare_arm) = match at.before.as_ref().map(|l| self.ix.offset(l.line, l.column)) {
            Some(b) => (b, false),
            None => self.opening(end)?,
        };
        let mut start = self.forward(start);
        while self.text[start..].starts_with(';') {
            start = self.forward(start + 1);
        }
        (start < end).then_some(Written { start, end, bare_arm, discarded })
    }

    /// The body of the `n`th arm of the `match` at `at`, written without braces.
    fn arm(&self, at: &At, n: usize) -> Option<Written> {
        let w = self.statement(at)?;
        let mut depth = 0usize;
        let mut arms = 0;
        let mut start = None;
        let code = self.code(w.start, w.end).collect::<Vec<_>>();
        for (k, &(i, c)) in code.iter().enumerate() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' if depth == 1 => return start.map(|s| self.bare(s, i)),
                '}' => depth = depth.saturating_sub(1),
                '>' if depth == 1 && start.is_none() && k > 0 && code[k - 1] == (i - 1, '=') => {
                    if arms == n {
                        start = Some(self.forward(i + 1));
                    }
                    arms += 1;
                }
                ',' if depth == 1 => {
                    if let Some(s) = start {
                        return Some(self.bare(s, i));
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn bare(&self, start: usize, end: usize) -> Written {
        Written { start, end: self.back(end).0, bare_arm: true, discarded: false }
    }

    /// Where the block or arm that ends at `end` opens: past its `{` or its `=>` (then `true`).
    fn opening(&self, end: usize) -> Option<(usize, bool)> {
        let mut depth = 0usize;
        let code = self.code(0, end).collect::<Vec<_>>();
        for (k, &(i, c)) in code.iter().enumerate().rev() {
            match c {
                ')' | ']' | '}' => depth += 1,
                '(' | '[' | '{' if depth == 0 => return Some((i + 1, false)),
                '(' | '[' | '{' => depth -= 1,
                '>' if depth == 0 && k > 0 && code[k - 1] == (i - 1, '=') => return Some((i + 1, true)),
                _ => {}
            }
        }
        None
    }

    /// The characters from `from` to `to` that are neither in a comment nor in a string.
    fn code(&self, from: usize, to: usize) -> impl Iterator<Item = (usize, char)> + '_ {
        let mut skip = self.masked.partition_point(|&(_, e)| e <= from);
        self.text[from..to].char_indices().map(move |(i, c)| (from + i, c)).filter(move |&(i, _)| {
            while self.masked.get(skip).is_some_and(|&(_, e)| e <= i) {
                skip += 1;
            }
            !self.masked.get(skip).is_some_and(|&(s, _)| s <= i)
        })
    }

    fn comment(&self, r: &&(usize, usize)) -> bool {
        self.text[r.0..].starts_with("//") || self.text[r.0..].starts_with("/*")
    }

    /// The next byte at or after `at` that is neither white space nor in a comment.
    fn forward(&self, mut at: usize) -> usize {
        loop {
            at = self.ix.skip_ws(at);
            match self.masked.iter().filter(|r| self.comment(r)).find(|r| r.0 <= at && at < r.1) {
                Some(r) => at = r.1,
                None => return at,
            }
        }
    }

    /// Where the code before `at` ends, and whether a `;` ended it.
    fn back(&self, mut at: usize) -> (usize, bool) {
        let mut semicolon = false;
        loop {
            let trimmed = self.text[..at].trim_end();
            match self.masked.iter().filter(|r| self.comment(r)).find(|r| r.0 < trimmed.len() && trimmed.len() <= r.1) {
                Some(r) => at = r.0,
                None if trimmed.ends_with(';') => {
                    semicolon = true;
                    at = trimmed.len() - 1;
                }
                None => return (trimmed.len(), semicolon),
            }
        }
    }

    fn starts_with(&self, at: usize, word: &str) -> bool {
        self.text[at..].strip_prefix(word).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    }
}

/// Two types that one value can have, as far as both are known.
fn fits(a: Option<&Type>, b: Option<&Type>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return true };
    let number = |t: &Type| matches!(t, Type::Infer | Type::Int | Type::Int32 | Type::Uint | Type::Float) || matches!(t, Type::Custom(n) if crate::type_classification::is_numeric_type(n));
    match (a, b) {
        (Type::Infer, t) | (t, Type::Infer) => number(t) || *t == Type::Infer,
        (Type::Option(x), Type::Option(y)) | (Type::Vec(x), Type::Vec(y)) => inner(x, y),
        (Type::Result(x, e), Type::Result(y, f)) => inner(x, y) && inner(e, f),
        _ => crate::ir::node::parser_type_to_base_type(a) == crate::ir::node::parser_type_to_base_type(b),
    }
}

/// The same inside another type, where an unknown part fits anything.
fn inner(a: &Type, b: &Type) -> bool {
    *a == Type::Infer || *b == Type::Infer || fits(Some(a), Some(b))
}
