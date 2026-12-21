//! The scoped walk over one function body: every local binding, and the first place each one is changed.
//!
//! A change is an assignment to the binding (`x = ..`, `x += ..`), an assignment through it (`x.f = ..`,
//! `x[i] = ..`), a call of a method that changes its receiver (`x.push(..)`, `x.items.push(..)`), passing it where
//! the callee changes the argument (`fill(x)`, `&mut x`), including inside a closure. Only bindings whose value the
//! declarations decide are judged by changes through them: a binding that holds a reference, or whose type is
//! unknown, is only judged by assignments to the binding itself.

use super::facts::Facts;
use super::param_moved::Leaves;
use super::types::{self, is_reference, strip_refs, user_type, Env};
use crate::parser::ast::core::{EnumPatternBinding, Expression, FunctionDecl, Pattern, Statement};
use crate::parser::{SourceLocation, Type, UnaryOp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `let` (also each name of a `let` pattern).
    Let,
    /// A `for` loop variable (each name of its pattern).
    For,
    /// Parameters, closure parameters, match arm and other pattern bindings: never reported.
    Other,
    /// A parameter whose uses are recorded (`param_moved.rs`, WJ0211).
    Parameter,
    /// A closure's own parameter (`fn_value.rs`, WJ0212).
    Closure,
    /// `self` in a method whose receiver is declared shared (`&self`), watched by `receiver_mut` (WJ0203).
    Receiver,
    /// A value parameter declared without `edit`: it may not be changed (WJ0218, `edit_marker.rs`).
    Unmarked,
}

#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    pub kind: Kind,
    pub declared_mut: bool,
    pub ty: Option<Type>,
    /// The `let` / `for` statement's own location (the parser records the end of the statement).
    pub stmt_end: SourceLocation,
    /// A parameter: its function's `parameters` buffer address and its index there (for its span, WJ0218).
    pub param: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Assign { compound: bool },
    Field,
    Element,
    Method(String),
    Argument(String),
    LendMut,
}

#[derive(Debug, Clone)]
pub struct Found {
    pub binding: Binding,
    pub change: Change,
    /// Location of the binding's name at the change (or of the enclosing `${..}`).
    pub at: SourceLocation,
    pub in_closure: bool,
}

pub struct Walker<'f> {
    pub(super) facts: &'f Facts,
    scopes: Vec<Vec<usize>>,
    pub(super) bindings: Vec<Binding>,
    reported: Vec<bool>,
    pub found: Vec<Found>,
    macro_locs: Vec<SourceLocation>,
    closure_depth: usize,
    pub(super) self_type: Option<Type>,
    /// Names declared `mut` in `for` patterns, by the `for` statement's (line, column) (the parser's side table).
    loop_mut: std::collections::HashSet<(usize, usize, String)>,
    /// `self` is a watched binding (a value of the impl type that must not change): see [`Kind::Receiver`].
    watch_receiver: bool,
    /// The traits each type parameter of the walked function is bound by.
    bounds: std::collections::HashMap<String, Vec<String>>,
    /// The names the `use` items in scope bring in (`imported_paths`): a bound written with a renamed import
    /// (`use crate::net::Bump as NetPort`, then `P: NetPort`) names the trait it imports (`Bump`).
    pub(super) imports: std::sync::Arc<std::collections::HashMap<String, String>>,
    /// Parameters are watched bindings: see [`Kind::Parameter`].
    pub(super) watch_parameters: bool,
    /// Where the value of the statement walked next goes, when it is the last of such a block.
    tail: Option<Leaves>,
    /// The walk is inside a closure or a task, which captures the parameters it names.
    pub(super) captures: bool,
    pub(super) uses: std::collections::HashMap<usize, super::param_moved::Use>,
    /// Functions used as values and closures (`fn_value.rs`).
    pub(super) values: super::fn_value::Values<'f>,
    /// ADR-0049: loop variables of a by-value loop over a place (binding id -> the loop it belongs to).
    by_value: std::collections::HashMap<usize, LoopCopy>,
    /// WJ0208: the first change of each such variable, with the loop it copies in.
    pub copies: Vec<(Found, LoopCopy)>,
    /// WJ0218 is checked: unmarked parameters are watched and call markers are matched (`edit_marker.rs`).
    pub(super) check_edit: bool,
    /// The parser's `edit` argument markers, by (line, column).
    pub(super) edit_markers: std::collections::HashSet<(usize, usize)>,
    /// The `for` iterable walked next (`for p in mut v` is not an old `&mut v`), by address.
    pub(super) iterable: usize,
    /// WJ0218 findings at calls and `&mut` expressions.
    pub edits: Vec<super::edit_marker::EditFinding>,
    /// The `edit` positions of a function value held in a local of no declared function type (binding id ->
    /// markers): `let g = |edit w: Vec<int>| ..`. A call through the local matches them.
    fn_marks: std::collections::HashMap<usize, Vec<bool>>,
}

impl Env for Walker<'_> {
    fn binding_type(&self, name: &str) -> Option<Option<Type>> {
        if name == "self" {
            return self.self_type.clone().map(Some);
        }
        self.lookup(name).map(|i| self.bindings[i].ty.clone())
    }
}

/// The text of a place a `for` loop iterates by value (`v`, `self.items`, `grid[r]`); `None` for anything else
/// (a range, a call, `v.clone()`): those loops walk a value of their own (ADR-0049). A computed index reads `i`.
fn place_text(e: &Expression<'_>) -> Option<String> {
    match e {
        // `for p in &v` walks shared references: a change through `p` is refused the same way
        Expression::Unary { op: UnaryOp::Ref, operand, .. } => place_text(operand),
        Expression::Identifier { name, .. } if !name.contains("::") => Some(name.clone()),
        Expression::FieldAccess { object, field, .. } => place_text(object).map(|o| format!("{o}.{field}")),
        Expression::Index { object, index, .. } => {
            let i = match index {
                Expression::Literal { value: crate::parser::Literal::Int(n), .. } => n.to_string(),
                other => place_text(other).unwrap_or_else(|| "i".to_string()),
            };
            place_text(object).map(|o| format!("{o}[{i}]"))
        }
        _ => None,
    }
}

/// A by-value loop over a place, for WJ0208's helps: the place and the loop's pattern as written (without `mut`),
/// and the pattern with `mut` on the changed variable alone.
#[derive(Clone, Debug)]
pub struct LoopCopy {
    pub place: String,
    pub pattern: String,
    pub pattern_mut: String,
}

/// A `for` pattern as source text; `mut_name` is the one binding written `mut`. `None` for patterns a loop
/// header cannot spell back (enum variants, literals).
fn pattern_text(p: &Pattern<'_>, mut_name: Option<&str>) -> Option<String> {
    match p {
        Pattern::Identifier(n) | Pattern::MutBinding(n) => {
            Some(if mut_name == Some(n.as_str()) { format!("mut {n}") } else { n.clone() })
        }
        Pattern::Wildcard => Some("_".to_string()),
        Pattern::Tuple(ps) => {
            let parts: Option<Vec<String>> = ps.iter().map(|q| pattern_text(q, mut_name)).collect();
            parts.map(|v| format!("({})", v.join(", ")))
        }
        Pattern::Reference(q) => pattern_text(q, mut_name).map(|t| format!("&{t}")),
        _ => None,
    }
}

/// The local a place expression is rooted at (`x`, `x.f`, `x[i].g`), with the root's location. A dereference, a
/// call or anything else in the chain is not a place of a local.
pub(super) fn place_root<'a>(e: &'a Expression<'a>) -> Option<(&'a str, &'a SourceLocation)> {
    match e {
        Expression::Identifier { name, location } => Some((name.as_str(), location)),
        Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => place_root(object),
        _ => None,
    }
}

impl<'f> Walker<'f> {
    pub fn new(facts: &'f Facts) -> Self {
        Walker {
            facts,
            scopes: Vec::new(),
            bindings: Vec::new(),
            reported: Vec::new(),
            found: Vec::new(),
            macro_locs: Vec::new(),
            closure_depth: 0,
            self_type: None,
            loop_mut: Default::default(),
            watch_receiver: false,
            bounds: Default::default(),
            imports: Default::default(),
            watch_parameters: false,
            tail: None,
            captures: false,
            uses: Default::default(),
            values: Default::default(),
            by_value: Default::default(),
            copies: Vec::new(),
            check_edit: false,
            edit_markers: Default::default(),
            iterable: 0,
            edits: Vec::new(),
            fn_marks: Default::default(),
        }
    }

    /// Check WJ0218 in this walk: unmarked parameters may not change and every call's markers match its callee.
    pub fn checking_edit(mut self, markers: &[(usize, usize)]) -> Self {
        self.check_edit = true;
        self.edit_markers = markers.iter().copied().collect();
        self
    }

    /// Record the first change of `self` in every function walked (its receiver is a shared borrow).
    pub fn watching_receiver(mut self) -> Self {
        self.watch_receiver = true;
        self
    }

    /// The `for` patterns' `mut` names recorded by the parser.
    pub fn with_loop_mut(mut self, names: &[(usize, usize, String)]) -> Self {
        self.loop_mut = names.iter().cloned().collect();
        self
    }

    pub(super) fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().flat_map(|s| s.iter().rev()).copied().find(|&i| self.bindings[i].name == name)
    }

    pub(super) fn bind(&mut self, b: Binding) {
        self.bindings.push(b);
        self.reported.push(false);
        let id = self.bindings.len() - 1;
        if let Some(s) = self.scopes.last_mut() {
            s.push(id);
        }
    }

    fn bind_other(&mut self, name: &str) {
        self.bind(Binding {
            name: name.to_string(),
            kind: Kind::Other,
            declared_mut: false,
            ty: None,
            stmt_end: None,
            param: None,
        });
    }

    pub fn function(&mut self, decl: &FunctionDecl<'_>) {
        self.self_type = decl.parent_type.as_ref().map(|p| Type::Custom(crate::type_classification::type_name_leaf(p).to_string()));
        // the traits each type parameter is bound by, from `<P: T>` and `where P: T` alike, each by its declared name
        self.bounds = Default::default();
        let declared = decl
            .type_params
            .iter()
            .map(|t| (&t.name, &t.bounds))
            .chain(decl.where_clause.iter().map(|(n, b)| (n, b)));
        for (name, traits) in declared {
            let named = traits
                .iter()
                .map(|t| crate::type_classification::declared_trait_name(t, &self.imports));
            self.bounds.entry(name.clone()).or_default().extend(named);
        }
        self.scopes.push(Vec::new());
        if self.watch_receiver && decl.parameters.iter().any(|p| p.name == "self") {
            let ty = self.self_type.clone();
            self.bind(Binding {
                name: "self".to_string(),
                kind: Kind::Receiver,
                declared_mut: false,
                ty,
                stmt_end: None,
                param: None,
            });
        }
        for (index, p) in decl.parameters.iter().enumerate() {
            if p.name == "self" {
                continue;
            }
            match &p.pattern {
                Some(pat) => self.bind_pattern(pat, None, Kind::Other, false, &None),
                None => {
                    // WJ0211 judges the unmarked parameters; an `edit` parameter is the caller's variable
                    let judged = self.watch_parameters
                        && !is_reference(&p.type_)
                        && !crate::parser::edit_marker::is_edit_parameter(p);
                    let unmarked = self.check_edit
                        && !is_reference(&p.type_)
                        && !p.is_mutable
                        && !crate::parser::edit_marker::is_edit_parameter(p);
                    let kind = if judged {
                        Kind::Parameter
                    } else if unmarked {
                        Kind::Unmarked
                    } else {
                        Kind::Other
                    };
                    self.bind(Binding {
                        name: p.name.clone(),
                        kind,
                        declared_mut: p.is_mutable,
                        ty: Some(p.type_.clone()),
                        stmt_end: None,
                        param: Some((decl.parameters.as_ptr() as usize, index)),
                    })
                }
            }
        }
        self.block(&decl.body, Some(Leaves::Returned));
        self.scopes.pop();
    }

    /// Walk the body of a trait's default method: nothing is judged but values and closures (`fn_value.rs`).
    pub(super) fn body(&mut self, parameters: &[crate::parser::ast::core::Parameter<'_>], body: &[&Statement<'_>]) {
        self.self_type = None;
        self.scopes.push(Vec::new());
        parameters.iter().for_each(|p| self.bind_other(&p.name));
        self.block(body, Some(Leaves::Returned));
        self.scopes.pop();
    }

    /// `leaves`: where the block's value goes (seen with the block's own bindings in scope).
    pub(super) fn block(&mut self, stmts: &[&Statement<'_>], leaves: Option<Leaves>) {
        self.scopes.push(Vec::new());
        for (i, s) in stmts.iter().enumerate() {
            self.tail = leaves.clone().filter(|_| i + 1 == stmts.len());
            self.stmt(s);
        }
        self.scopes.pop();
    }

    fn bind_pattern(&mut self, p: &Pattern<'_>, ty: Option<Type>, kind: Kind, all_mut: bool, end: &SourceLocation) {
        let ty_ref = ty.as_ref().map(strip_refs);
        // a binding inside a pattern matched through a reference holds a reference
        let through_ref = ty.as_ref().is_some_and(is_reference);
        let part = |t: Option<Type>| if through_ref { t.map(|t| Type::Reference(Box::new(t))) } else { t };
        match p {
            Pattern::Identifier(n) => {
                self.bind(Binding {
                    name: n.clone(),
                    kind,
                    declared_mut: all_mut,
                    ty,
                    stmt_end: end.clone(),
                    param: None,
                });
            }
            Pattern::MutBinding(n) => {
                self.bind(Binding {
                    name: n.clone(),
                    kind,
                    declared_mut: true,
                    ty,
                    stmt_end: end.clone(),
                    param: None,
                });
            }
            Pattern::Ref(n) | Pattern::RefMut(n) => self.bind_other(n),
            Pattern::Tuple(ps) => {
                for (i, q) in ps.iter().enumerate() {
                    let t = match ty_ref {
                        Some(Type::Tuple(ts)) => ts.get(i).cloned().filter(|t| *t != Type::Infer),
                        _ => None,
                    };
                    self.bind_pattern(q, part(t), kind, all_mut, end);
                }
            }
            Pattern::Reference(q) => {
                let t = match ty_ref {
                    Some(t) if through_ref => Some(t.clone()),
                    _ => None,
                };
                self.bind_pattern(q, t, kind, all_mut, end);
            }
            Pattern::Or(ps) => {
                // names of an or-pattern are matched values, not declared locals
                for q in ps {
                    self.bind_pattern(q, None, Kind::Other, all_mut, end);
                }
            }
            Pattern::EnumVariant(variant, binding) => {
                let payload = self.payload_types(variant, ty_ref);
                match binding {
                    EnumPatternBinding::Single(n) => {
                        let t = payload.as_ref().and_then(|ts| ts.first().cloned());
                        self.bind(Binding {
                            name: n.clone(),
                            kind,
                            declared_mut: all_mut,
                            ty: part(t),
                            stmt_end: end.clone(),
                            param: None,
                        });
                    }
                    EnumPatternBinding::Tuple(ps) => {
                        for (i, q) in ps.iter().enumerate() {
                            let t = payload.as_ref().and_then(|ts| ts.get(i).cloned());
                            self.bind_pattern(q, part(t), kind, all_mut, end);
                        }
                    }
                    EnumPatternBinding::Struct(fields, _) => {
                        let leaf = crate::type_classification::type_name_leaf(variant);
                        let declared = self.facts.fields.get(leaf).filter(|_| self.facts.types.contains(leaf));
                        for (f, q) in fields {
                            let t = declared.and_then(|fs| fs.get(f).cloned());
                            self.bind_pattern(q, part(t), kind, all_mut, end);
                        }
                    }
                    EnumPatternBinding::None | EnumPatternBinding::Wildcard => {}
                }
            }
            Pattern::Wildcard | Pattern::Literal(_) | Pattern::Range { .. } => {}
        }
    }

    /// Payload types of `Some(..)`, `Ok(..)`, `Err(..)` or a user enum variant matched against `ty`.
    fn payload_types(&self, variant: &str, ty: Option<&Type>) -> Option<Vec<Type>> {
        let leaf = crate::type_classification::type_name_leaf(variant);
        match (leaf, ty?) {
            ("Some", Type::Option(t)) | ("Ok", Type::Result(t, _)) | ("Err", Type::Result(_, t)) => Some(vec![(**t).clone()]),
            _ => {
                let owner = variant.rsplit_once("::").map(|(o, _)| crate::type_classification::type_name_leaf(o))?;
                self.facts.variants.get(owner)?.get(leaf).cloned()
            }
        }
    }

    fn stmt(&mut self, s: &Statement<'_>) {
        let tail = self.tail.take();
        match s {
            Statement::Let { pattern, mutable, type_, value, else_block, location } => {
                self.values.expect_formal(type_.as_ref(), value);
                self.value(value, Leaves::Bound);
                if let Some(b) = else_block {
                    self.block(b, None);
                }
                let ty = type_
                    .clone()
                    .or_else(|| types::type_of(self.facts, self, value));
                let marks = if type_.is_none() {
                    self.value_marks(value)
                } else {
                    None
                };
                self.bind_pattern(pattern, ty, Kind::Let, *mutable, location);
                if let (Some(m), Pattern::Identifier(_) | Pattern::MutBinding(_)) = (marks, pattern)
                {
                    self.fn_marks.insert(self.bindings.len() - 1, m);
                }
            }
            Statement::Const { name, value, .. } | Statement::Static { name, value, .. } => {
                self.expr(value);
                self.bind_other(name);
            }
            Statement::Assignment { target, value, compound_op, .. } => {
                self.rebind(target, value);
                match compound_op {
                    None if matches!(target, Expression::Identifier { .. }) => self.value(value, Leaves::Bound),
                    None => self.value(value, Leaves::Stored),
                    Some(_) => self.expr(value),
                }
                self.assigned(target, compound_op.is_some());
            }
            Statement::Return { value, .. } | Statement::Break { value, .. } => {
                if let Some(v) = value {
                    self.value(v, Leaves::Returned);
                }
            }
            Statement::Expression { expr, .. } => match tail {
                Some(how) => self.value(expr, how),
                None => self.expr(expr),
            },
            Statement::If { condition, then_block, else_block, .. } => {
                self.expr(condition);
                self.block(then_block, tail.clone());
                if let Some(b) = else_block {
                    self.block(b, tail);
                }
            }
            Statement::Match { value, arms, .. } => {
                self.expr(value);
                for arm in arms {
                    self.scopes.push(Vec::new());
                    self.bind_pattern(&arm.pattern, None, Kind::Other, false, &None);
                    if let Some(g) = arm.guard {
                        self.expr(g);
                    }
                    match &tail {
                        Some(how) => self.value(arm.body, how.clone()),
                        None => self.expr(arm.body),
                    }
                    self.scopes.pop();
                }
            }
            Statement::For { pattern, iterable, body, location, .. } => {
                // review M7: `for p in mut v` changes `v` even when its type is unknown (another module's return value);
                // a typed place is counted by `changed_through` below
                if let Expression::Unary { op: UnaryOp::MutRef, operand: root @ Expression::Identifier { name, location: at }, .. } = iterable {
                    if types::type_of(self.facts, self, root).is_none() {
                        self.change(name, Change::LendMut, at, false);
                    }
                }
                self.iterable = *iterable as *const Expression<'_> as *const () as usize;
                self.expr(iterable);
                self.scopes.push(Vec::new());
                // ADR-0002 (owner decision): a loop variable that is assigned or changed through is declared `mut`
                // (`for mut x in ..`, `for (k, mut v) in ..`), over a range or a collection alike. The iteration's
                // borrow (iter / iter_mut / into_iter) stays inferred; `mut` is the visible sign the loop writes.
                let elem = types::type_of(self.facts, self, iterable).and_then(|t| element_type(&t));
                self.bind_pattern(pattern, elem, Kind::For, false, location);
                // ADR-0049: in `for p in mut v` (`&mut v`) the variable is the element and may change; over a place
                // by value it is a copy, and its first change is WJ0208
                let writing = matches!(iterable, Expression::Unary { op: UnaryOp::MutRef, .. });
                let copied = if writing { None } else { place_text(iterable) };
                let loop_scope = self.scopes.last().cloned().unwrap_or_default();
                for id in loop_scope {
                    let declared = location.as_ref().is_some_and(|l| self.loop_mut.contains(&(l.line, l.column, self.bindings[id].name.clone())));
                    if declared || writing {
                        self.bindings[id].declared_mut = true;
                    }
                    if let Some(place) = &copied {
                        let name = self.bindings[id].name.clone();
                        let plain = pattern_text(pattern, None).unwrap_or_else(|| name.clone());
                        let pattern_mut = pattern_text(pattern, Some(&name)).unwrap_or_else(|| format!("mut {name}"));
                        self.by_value.insert(id, LoopCopy { place: place.clone(), pattern: plain, pattern_mut });
                    }
                }
                self.block(body, None);
                self.scopes.pop();
            }
            Statement::While { condition, body, .. } => {
                self.expr(condition);
                self.block(body, None);
            }
            Statement::Loop { body, .. } => self.block(body, None),
            Statement::Defer { statement, .. } => self.stmt(statement),
            Statement::Continue { .. } | Statement::Use { .. } => {}
        }
    }

    /// The index expressions inside a place are reads.
    fn place_reads(&mut self, e: &Expression<'_>) {
        match e {
            Expression::FieldAccess { object, .. } => self.place_reads(object),
            Expression::Index { object, index, .. } => {
                self.place_reads(object);
                self.expr(index);
            }
            Expression::Identifier { name, location } => self.named(e, name, location),
            other => self.expr(other),
        }
    }

    /// Whether every step of a place below its root holds a value (not a reference): `x.a.b` changes `x` only when
    /// `x` and `x.a` are values the declarations decide.
    fn place_of_value(&self, e: &Expression<'_>) -> bool {
        match e {
            Expression::Identifier { .. } => true,
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                types::type_of(self.facts, self, object).is_some_and(|t| !is_reference(&t)) && self.place_of_value(object)
            }
            _ => false,
        }
    }

    fn assigned(&mut self, target: &Expression<'_>, compound: bool) {
        self.place_reads(target);
        match target {
            Expression::Identifier { name, location } => self.change(name, Change::Assign { compound }, location, false),
            Expression::FieldAccess { .. } | Expression::Index { .. } => {
                if let Some((root, loc)) = place_root(target) {
                    // a loop variable is changed by an assignment through it whatever its element type
                    let loop_var = self.lookup(root).is_some_and(|i| matches!(self.bindings[i].kind, Kind::For | Kind::Closure));
                    if loop_var || self.place_of_value(target) {
                        let change = if matches!(target, Expression::Index { .. }) { Change::Element } else { Change::Field };
                        self.change(root, change, loc, true);
                    }
                }
            }
            _ => {}
        }
    }

    /// `place` is changed through (a receiver or an argument the callee changes).
    fn changed_through(&mut self, place: &Expression<'_>, change: Change) {
        let place = match place {
            Expression::Unary { op: UnaryOp::MutRef, operand, .. } => operand,
            other => other,
        };
        if let Some((root, loc)) = place_root(place) {
            if self.place_of_value(place) && types::type_of(self.facts, self, place).is_some_and(|t| !is_reference(&t)) {
                self.change(root, change, loc, true);
            }
        }
    }

    /// Record the first change of the binding `name` resolves to. `through` changes (fields, elements, receivers,
    /// arguments) count only for a `let` binding whose declared or inferred type is a value.
    pub(super) fn change(&mut self, name: &str, change: Change, at: &SourceLocation, through: bool) {
        let Some(id) = self.lookup(name) else { return };
        if let Some(place) = self.by_value.remove(&id) {
            let found = Found { binding: self.bindings[id].clone(), change: change.clone(), at: at.clone(), in_closure: self.closure_depth > 0 };
            self.copies.push((found, place));
            // one error per variable: WJ0208's fix (`for p in mut v`) also settles WJ0051, whose `for mut p` would not
            self.reported[id] = true;
            return;
        }
        let b = &self.bindings[id];
        if b.declared_mut || self.reported[id] || b.kind == Kind::Other {
            return;
        }
        let judged_through = match b.kind {
            Kind::Let | Kind::Receiver | Kind::Parameter | Kind::Unmarked => {
                b.ty.as_ref().is_some_and(|t| !is_reference(t))
            }
            Kind::For | Kind::Closure => true,
            Kind::Other => false,
        };
        if through && !judged_through {
            return;
        }
        let at = self.written_at(at);
        self.reported[id] = true;
        let found = Found { binding: b.clone(), change, at, in_closure: self.closure_depth > 0 };
        match found.binding.kind {
            Kind::Parameter => self.uses.entry(id).or_default().changed = Some(found),
            Kind::Closure => self.values.closure_changed(found),
            _ => self.found.push(found),
        }
    }

    /// A location inside `${..}` is the enclosing macro's.
    pub(super) fn written_at(&self, at: &SourceLocation) -> SourceLocation {
        match (at, self.macro_locs.last()) {
            (Some(l), Some(m)) if l.file.as_os_str().is_empty() => m.clone(),
            _ => at.clone(),
        }
    }

    fn args_lent(&mut self, lends: &[bool], callee: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        for (i, (_, a)) in arguments.iter().enumerate() {
            if lends.get(i).copied().unwrap_or(false) {
                self.closure_parameter_lent(a, callee);
                // with WJ0218 the marker says what changes: a marked argument is a change of its place (the `Unary`
                // arm of `expr`), an unmarked one is `edit-arg-missing`
                if !self.check_edit {
                    self.changed_through(a, Change::Argument(callee.to_string()));
                }
            }
        }
    }

    /// The `edit` positions of a function value: a closure literal (`|edit w: Vec<int>| ..`) or a local that holds
    /// one. `None` when no declaration decides them.
    fn value_marks(&self, value: &Expression<'_>) -> Option<Vec<bool>> {
        match value {
            Expression::Closure { parameters, .. } => {
                // the parser writes `|edit w: T|` as `w: &mut T` in the closure's text
                Some(
                    parameters
                        .iter()
                        .map(|p| {
                            p.split_once(':')
                                .is_some_and(|(_, t)| t.trim_start().starts_with("&mut"))
                        })
                        .collect(),
                )
            }
            Expression::Identifier { name, .. } => match self.lookup(name) {
                Some(id) => self
                    .fn_marks
                    .get(&id)
                    .cloned()
                    .or_else(|| self.bindings[id].ty.as_ref().and_then(fn_type_marks)),
                // a function named as a value is WJ0212's (`fn_value.rs`): its `edit` parameter travels only where a declared
                // function type says so, and a local of no declared type is refused there, once
                None => None,
            },
            other => types::type_of(self.facts, self, other)
                .as_ref()
                .and_then(fn_type_marks),
        }
    }

    /// A call through a function value (`g(edit a)` with `g` a closure or a parameter of type `fn(edit T)`): the value's
    /// type decides the markers, as a declaration does for a direct call (SPEC-OWN-004, WJ0218).
    fn call_through_value(
        &mut self,
        function: &Expression<'_>,
        callee: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) {
        match self.value_marks(function) {
            Some(marks) => self.check_marks(&marks, callee, arguments, None),
            // a value whose type is not known here: its markers are not checked, but its `edit` places may still not
            // overlap (WJ0219)
            None => self.check_overlaps(callee, arguments, None),
        }
    }

    pub(super) fn expr(&mut self, e: &Expression<'_>) {
        match e {
            Expression::MethodCall { object, method, arguments, .. } => {
                self.method_call(object, method, arguments);
                self.receiver_reads(object);
                for (_, a) in arguments {
                    self.expr(a);
                }
            }
            Expression::Call { function, arguments, .. } => {
                if let Expression::Identifier { name, .. } = &**function {
                    if self.lookup(name).is_none() {
                        let (owner, f) = types::path_call(self.facts, name);
                        self.function_takes(owner, f, arguments);
                        let callee = match owner {
                            Some(o) => self.facts.method(o, f).filter(|c| !c.has_self),
                            None => self.facts.function(name),
                        };
                        if let Some(c) = callee {
                            let lends = c.lends_param.clone();
                            self.args_lent(&lends, f, arguments);
                            let marked = c.marked.clone();
                            self.check_marks(&marked, f, arguments, None);
                        } else if let Some(c) = owner
                            .and_then(|o| self.facts.method(o, f))
                            .filter(|c| c.has_self)
                        {
                            // `Q::up(q)`: the receiver is the first argument, marked when `up` changes `self`
                            let marked: Vec<bool> = std::iter::once(c.changes_receiver)
                                .chain(c.marked.iter().copied())
                                .collect();
                            self.check_marks(
                                &marked,
                                f,
                                arguments,
                                arguments.first().map(|(_, r)| *r),
                            );
                        } else if matches!(
                            name.as_str(),
                            "println" | "print" | "eprintln" | "eprint" | "format" | "panic"
                        ) {
                            // the printing builtins only read, as their `!` forms do
                            let args: Vec<&Expression<'_>> =
                                arguments.iter().map(|(_, a)| *a).collect();
                            self.macro_arguments(name, &args);
                        } else {
                            // a std function, a constructor (`Some`, a tuple struct, a variant) or a name two
                            // declarations disagree on: an `edit` argument needs a declaration that says `edit` there
                            self.check_undecided(false, f, arguments, None);
                        }
                        self.call_leaves(name, arguments);
                    } else {
                        // a function value held in a local (a closure, a parameter of a function type): its type
                        // says which arguments are `edit`, as a declaration does
                        self.call_through_value(function, name, arguments);
                    }
                } else {
                    self.values.expect_by_value(function);
                    self.expr(function);
                    let callee =
                        place_text(function).unwrap_or_else(|| "the function value".to_string());
                    self.call_through_value(function, &callee, arguments);
                }
                for (_, a) in arguments {
                    self.expr(a);
                }
            }
            Expression::Unary { op, operand, .. } => {
                if *op == UnaryOp::MutRef {
                    self.mut_ref(e);
                    self.changed_through(e, Change::LendMut);
                }
                self.expr(operand);
            }
            Expression::Closure { parameters, body, .. } => {
                self.scopes.push(Vec::new());
                let contract = self.values.contract_of(e);
                for (i, p) in parameters.iter().enumerate() {
                    self.closure_parameter(p, i, &contract);
                }
                self.closure_depth += 1;
                self.capturing(body);
                self.closure_depth -= 1;
                self.scopes.pop();
            }
            Expression::Block { statements, .. } => self.block(statements, None),
            Expression::MacroInvocation {
                args,
                location,
                name,
                ..
            } => {
                self.macro_arguments(name, args);
                self.macro_locs.push(location.clone());
                for a in args {
                    self.expr(a);
                }
                self.macro_locs.pop();
            }
            Expression::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            Expression::FieldAccess { object, field, location } if self.method_value(object, field, location) => {}
            Expression::FieldAccess { object, .. } | Expression::Cast { expr: object, .. } | Expression::TryOp { expr: object, .. } | Expression::Await { expr: object, .. } | Expression::Scope { body: object, .. } => self.expr(object),
            Expression::AsyncCall { expr: task, .. } | Expression::SpawnCall { expr: task, .. } => self.capturing(task),
            Expression::Select { arms, .. } => {
                for a in arms {
                    if let Some(s) = a.source {
                        self.expr(s);
                    }
                    self.scopes.push(Vec::new());
                    self.bind_pattern(&a.pattern, None, Kind::Other, false, &None);
                    self.expr(a.body);
                    self.scopes.pop();
                }
            }
            Expression::Index { object, index, .. } => {
                self.expr(object);
                self.expr(index);
            }
            Expression::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            Expression::StructLiteral { name, fields, .. } => {
                for (field, v) in fields {
                    self.field_takes(name, field, v);
                    self.value(v, Leaves::Stored);
                }
            }
            Expression::MapLiteral { pairs, .. } => {
                for (k, v) in pairs {
                    for x in [k, v] {
                        self.value(x, Leaves::Stored);
                    }
                }
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                for x in elements {
                    self.value(x, Leaves::Stored);
                }
            }
            Expression::Identifier { name, location } => self.named(e, name, location),
            Expression::Literal { .. } => {}
        }
    }

    /// Reads inside a receiver chain (`a[i].f`, `make().g`), without counting the chain itself again.
    fn receiver_reads(&mut self, object: &Expression<'_>) {
        match object {
            Expression::Identifier { name, location } => self.captured(name, location),
            Expression::FieldAccess { object, .. } => self.receiver_reads(object),
            Expression::Index { object, index, .. } => {
                self.receiver_reads(object);
                self.expr(index);
            }
            other => self.expr(other),
        }
    }

    fn method_call(&mut self, object: &Expression<'_>, method: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        // `Type::f(..)` written as a call on the type name
        if let Expression::Identifier { name, .. } = object {
            if self.lookup(name).is_none() && name != "self" {
                self.function_takes(Some(name), method, arguments);
                if let Some(c) = self.facts.method(name, method).filter(|c| !c.has_self) {
                    let lends = c.lends_param.clone();
                    self.args_lent(&lends, method, arguments);
                    let marked = c.marked.clone();
                    self.check_marks(&marked, method, arguments, None);
                } else if let Some(c) = self.facts.method(name, method).filter(|c| c.has_self) {
                    // `Q.up(q)`: the receiver is the first argument, marked when `up` changes `self`
                    let marked: Vec<bool> = std::iter::once(c.changes_receiver)
                        .chain(c.marked.iter().copied())
                        .collect();
                    self.check_marks(
                        &marked,
                        method,
                        arguments,
                        arguments.first().map(|(_, r)| *r),
                    );
                } else {
                    self.check_undecided(false, method, arguments, None);
                }
                self.call_leaves(&format!("{name}::{method}"), arguments);
                return;
            }
        }
        let Some(recv) = types::type_of(self.facts, self, object) else {
            // a receiver of unknown type: only a method some declaration marks takes `edit`
            self.check_undecided(true, method, arguments, Some(object));
            return;
        };
        let bound = match strip_refs(&recv) {
            Type::Generic(n) | Type::Custom(n) => self.bounds.get(n).and_then(|b| b.iter().find(|t| self.facts.method(t, method).is_some()).cloned()),
            // `impl Meter` / `impl Seen + Meter`: the bound that declares the method
            Type::ImplTrait(n) => n
                .split('+')
                .map(|t| crate::type_classification::declared_trait_name(t, &self.imports))
                .find(|t| self.facts.method(t, method).is_some()),
            _ => None,
        };
        if let Some(owner) = bound.as_deref().or_else(|| user_type(self.facts, &recv)) {
            self.function_takes(Some(owner), method, arguments);
            let Some(c) = self.facts.method(owner, method).cloned() else {
                self.check_undecided(true, method, arguments, Some(object));
                return;
            };
            if c.changes_receiver && !is_reference(&recv) {
                self.changed_through(object, Change::Method(method.to_string()));
            }
            self.args_lent(&c.lends_param, method, arguments);
            self.check_marks(&c.marked, method, arguments, Some(object));
            self.user_call_leaves(Some(owner), method, arguments);
            return;
        }
        let changes = self.facts.core.as_ref().and_then(|core| core.changes_receiver(&recv, method));
        if changes == Some(true) && !is_reference(&recv) {
            self.changed_through(object, Change::Method(method.to_string()));
        }
        // a declared formal that is not a reference takes the value
        let Some(sig) = self
            .facts
            .core
            .as_ref()
            .and_then(|core| core.method_signature(&recv, method, &[]))
        else {
            // not a core method: a user trait implemented for a core type, or no method at all
            self.check_undecided(true, method, arguments, Some(object));
            return;
        };
        // a std method changes only its receiver: every argument it declares lent is `&mut` in the core surface
        let marks: Vec<bool> = sig
            .params
            .iter()
            .map(|t| matches!(t, Type::MutableReference(_)))
            .collect();
        self.check_marks(&marks, method, arguments, Some(object));
        self.core_takes(&recv, method, &sig.params, arguments);
        let kept: Vec<bool> = sig.params.iter().map(|t| !is_reference(t)).collect();
        let keeps_scalar = self.core_keeps_scalar(&recv, method);
        self.arguments_leave(&kept, &keeps_scalar, method, arguments);
    }
}

/// The `edit` positions of a function or closure type (`fn(edit Vec<int>)`, `Box<dyn Fn(edit int)>`): the parser
/// carries a marked parameter type as `&mut T`.
fn fn_type_marks(t: &Type) -> Option<Vec<bool>> {
    match strip_refs(t) {
        Type::FunctionPointer { params, .. } | Type::ClosureTrait { params, .. } => Some(
            params
                .iter()
                .map(|p| matches!(p, Type::MutableReference(_)))
                .collect(),
        ),
        Type::Parameterized(n, args)
            if crate::type_classification::type_name_leaf(n) == "Box" && args.len() == 1 =>
        {
            fn_type_marks(&args[0])
        }
        _ => None,
    }
}

/// The type of one item of a loop over a value of type `t`: a sequence's element, a map's `(key, value)`.
fn element_type(t: &Type) -> Option<Type> {
    match strip_refs(t) {
        Type::Vec(e) | Type::Array(e, _) => Some((**e).clone()),
        Type::Parameterized(n, args) => {
            let leaf = crate::type_classification::type_name_leaf(n);
            if crate::typing::core_surface::is_map_container(leaf) && args.len() == 2 {
                Some(Type::Tuple(args.clone()))
            } else if crate::typing::core_surface::is_element_container(leaf) && args.len() == 1 {
                Some(args[0].clone())
            } else {
                None
            }
        }
        _ => None,
    }
}
