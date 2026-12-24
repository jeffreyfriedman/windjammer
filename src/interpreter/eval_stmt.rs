//! Statement execution: blocks, bindings, assignment, control flow, loops, match.

use super::engine::Interpreter;
use super::error::{panic_ctl, semantic, unsupported, Ctl, R};
use super::eval_expr::stmt_loc;
use super::int::IntTy;
use super::place::deref_value;
use super::value::*;
use crate::parser::{Expression, Pattern, Statement};
use std::rc::Rc;

impl Interpreter {
    /// Execute statements in the *current* scope; the value of the last statement is the result.
    /// A `use` among them counts for all of them, also those above it, and for nothing after the block (as in Rust).
    pub(crate) fn exec_stmts(&mut self, stmts: &[&'static Statement<'static>]) -> R {
        if !stmts.iter().any(|s| matches!(s, Statement::Use { .. })) {
            return self.exec_each(stmts);
        }
        let outer = self.scope.module;
        for s in stmts {
            if let Statement::Use { path, alias, .. } = s {
                self.mark(stmt_loc(s));
                self.bind_body_use(s, path, alias.as_deref())?;
            }
        }
        let r = self.exec_each(stmts);
        // the body of a function ends with its frame; its `defer`s and `@ensures` still see the imports
        if !self.scope.marks.is_empty() {
            self.scope.module = outer;
        }
        r
    }

    fn exec_each(&mut self, stmts: &[&'static Statement<'static>]) -> R {
        let mut last = Value::Unit;
        let n = stmts.len();
        for (i, s) in stmts.iter().enumerate() {
            // `let x = match json.parse_string(..) { Ok(v) => v, .. }` with no annotation: the target type
            // is the formal `x` is passed to next.
            if let Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_: None, value, .. } = s {
                if super::generics::typed_parse_source(value).is_some() {
                    if let Some(t) = self.type_from_later_use(n, &stmts[i + 1..]) {
                        self.expect_type_of(value, &t);
                    }
                }
            }
            let v = self.exec_stmt(s)?;
            if i + 1 == n {
                last = v;
            } else if !self.drop_types.is_empty() && matches!(s, Statement::Expression { .. }) {
                // a discarded temporary is dropped at the end of its statement
                self.drop_unreachable(&[v], &[])?;
            }
        }
        Ok(last)
    }

    /// Execute a nested block in its own scope.
    pub(crate) fn exec_block(&mut self, stmts: &[&'static Statement<'static>]) -> R {
        self.push_scope();
        let r = self.exec_stmts(stmts);
        self.pop_scope(r)
    }

    pub(crate) fn run_defers(&mut self, r: R) -> R {
        let defers = std::mem::take(&mut self.scope.defers);
        let mut r = r;
        for (module, d) in defers.into_iter().rev() {
            self.scope.module = module; // with the imports of the block that wrote it
            if let Err(e) = self.exec_stmt(d) {
                if r.is_ok() {
                    r = Err(e);
                }
            }
        }
        r
    }

    #[inline]
    pub(crate) fn exec_stmt(&mut self, s: &'static Statement<'static>) -> R {
        if self.debug.is_some() {
            return self.exec_stmt_debugged(s); // `wj replay` (ADR-0035)
        }
        self.exec_stmt_plain(s)
    }

    pub(crate) fn exec_stmt_plain(&mut self, s: &'static Statement<'static>) -> R {
        self.mark(stmt_loc(s));
        match s {
            Statement::Expression { expr, .. } => self.eval_raw(expr),

            Statement::Let { pattern, type_, value, else_block, .. } => {
                if let Some(t) = type_ {
                    self.expect_type_of(value, t);
                }
                let mut v = match pattern {
                    // `let r = &mut x` keeps the reference
                    Pattern::Identifier(_) | Pattern::MutBinding(_) => self.eval_raw_binding(value)?,
                    _ => self.eval(value)?,
                };
                if let Some(t) = type_ {
                    if !matches!(v, Value::Ref(_)) {
                        v = self.coerce(v, t)?;
                    }
                }
                self.note_move(value);
                match pattern {
                    Pattern::Identifier(n) | Pattern::MutBinding(n) => {
                        self.define(n.as_str(), v);
                    }
                    Pattern::Wildcard => {
                        self.drop_unreachable(&[v], &[])?;
                    }
                    pat => {
                        let mut binds = Vec::new();
                        if self.match_pattern(pat, &v, None, false, &mut binds) {
                            for (n, b) in binds {
                                self.define(n, b);
                            }
                        } else if let Some(eb) = else_block {
                            let r = self.exec_block(eb);
                            return match r {
                                Ok(_) => Err(semantic("`let ... else` block must diverge")),
                                Err(e) => Err(e),
                            };
                        } else {
                            return Err(semantic("refutable pattern in `let`"));
                        }
                    }
                }
                Ok(Value::Unit)
            }

            Statement::Const { name, value, type_, .. } | Statement::Static { name, value, type_, .. } => {
                let v = self.eval(value)?;
                let v = self.coerce(v, type_)?;
                self.define(name.as_str(), v);
                Ok(Value::Unit)
            }

            Statement::Assignment { target, value, compound_op, .. } => {
                self.exec_assign(target, value, *compound_op)?;
                if compound_op.is_none() {
                    self.note_assign(target);
                    self.note_move(value);
                }
                Ok(Value::Unit)
            }

            Statement::Return { value, .. } => {
                let v = match value {
                    Some(e) => {
                        if let Some(rt) = self.scope.ret_ty {
                            self.expect_type_of(e, rt);
                        }
                        self.eval(e)?
                    }
                    None => Value::Unit,
                };
                Err(Ctl::Return(v))
            }

            Statement::If { condition, then_block, else_block, .. } => {
                let c = deref_value(self.eval(condition)?)?;
                match c {
                    Value::Bool(true) => self.exec_block(then_block),
                    Value::Bool(false) => match else_block {
                        Some(b) => self.exec_block(b),
                        None => Ok(Value::Unit),
                    },
                    other => Err(semantic(format!("`if` condition must be bool, found {}", other.type_name()))),
                }
            }

            Statement::Match { value, arms, .. } => self.exec_match(value, arms),

            Statement::While { condition, body, label, .. } => {
                loop {
                    match self.eval(condition)? {
                        Value::Bool(true) => {}
                        Value::Bool(false) => break,
                        other => return Err(semantic(format!("`while` condition must be bool, found {}", other.type_name()))),
                    }
                    let r = self.exec_block(body);
                    if loop_exit(r, label.as_deref())?.is_some() {
                        break;
                    }
                }
                Ok(Value::Unit)
            }

            // A `loop` evaluates to its `break value` (Unit for a plain `break`).
            Statement::Loop { body, label, .. } => {
                loop {
                    let r = self.exec_block(body);
                    if let Some(v) = loop_exit(r, label.as_deref())? {
                        return Ok(v);
                    }
                }
            }

            Statement::For { pattern, iterable, body, label, .. } => self.exec_for(pattern, iterable, body, label.as_deref()),

            Statement::Break { label, value, .. } => {
                let v = match value {
                    Some(e) => self.eval(e)?,
                    None => Value::Unit,
                };
                Err(Ctl::Break(Box::new((label.clone(), v))))
            }
            Statement::Continue { label, .. } => Err(Ctl::Continue(Box::new(label.clone()))),
            Statement::Defer { statement, .. } => {
                self.scope.defers.push((self.scope.module, statement));
                Ok(Value::Unit)
            }
            Statement::Use { .. } => Ok(Value::Unit), // bound when its block began
        }
    }

    fn eval_raw_binding(&mut self, e: &'static Expression<'static>) -> R {
        if let Expression::Unary { op: crate::parser::UnaryOp::MutRef, .. } = e {
            return self.eval_raw(e);
        }
        // a guard/reference returned by a call (`cell.borrow_mut()`, `lock().unwrap()`) stays a reference
        if let Expression::MethodCall { .. } | Expression::Block { .. } | Expression::Call { .. } = e {
            return self.eval_raw(e);
        }
        self.eval(e)
    }

    fn exec_assign(
        &mut self,
        target: &'static Expression<'static>,
        value: &'static Expression<'static>,
        op: Option<crate::parser::CompoundOp>,
    ) -> R<()> {
        // `r = &mut x` on a variable holding a reference rebinds it, as Rust's reference assignment does;
        // following the new reference would instead write x's value through the old one
        // (test-only mutant `refwrite`, debug builds: write through)
        let write_through = cfg!(debug_assertions) && self.jit_mutant.as_deref() == Some("refwrite");
        if let (Expression::Identifier { name, .. }, Expression::Unary { op: crate::parser::UnaryOp::MutRef, .. }, None, false) =
            (target, value, op, write_through)
        {
            if let Some(var) = self.lookup_var(name).filter(|v| matches!(&*v.borrow(), Value::Ref(p) if p.guard.is_none())) {
                let rhs = self.eval_raw(value)?;
                if matches!(rhs, Value::Ref(_)) {
                    *var.borrow_mut() = rhs;
                    return Ok(());
                }
                let place = self.resolve_place(target)?.ok_or_else(|| semantic("invalid left-hand side of assignment"))?;
                return self.assign_to_place(target, place, rhs, op);
            }
        }
        let rhs = self.eval_keep_guard(value)?;
        if let Expression::Identifier { name, .. } = target {
            if name == "_" {
                return Ok(());
            }
        }
        let place = match self.resolve_place(target)? {
            Some(p) => p,
            None => return Err(semantic("invalid left-hand side of assignment")),
        };
        // writing a Ref value into a plain variable rebinds the variable
        if let (Expression::Identifier { name, .. }, Value::Ref(_)) = (target, &rhs) {
            if let Some(slot) = self.lookup_var(name) {
                *slot.borrow_mut() = rhs;
                return Ok(());
            }
        }
        self.assign_to_place(target, place, rhs, op)
    }

    /// The store half of an assignment (also the resolved engine's): mark the target, compute the
    /// new value (`retag` for `=`, the operator for `op=`, in-place string append), write it.
    pub(crate) fn assign_to_place(
        &mut self,
        target: &'static Expression<'static>,
        place: super::value::Place,
        rhs: Value,
        op: Option<crate::parser::CompoundOp>,
    ) -> R<()> {
        self.mark(super::eval_expr::expr_loc(target));
        let new = match op {
            None => {
                let old = place.read().ok();
                match old {
                    Some(o) => retag(o, rhs),
                    None => rhs,
                }
            }
            Some(cop) => {
                let cur = place.read()?;
                let cur = deref_value(cur)?;
                if let (Value::Str(a), Value::Str(b), crate::parser::CompoundOp::Add) = (&cur, &rhs, cop) {
                    // in-place string append (amortised O(1))
                    let b = b.clone();
                    let _ = a;
                    place.with_mut(|t| {
                        if let Value::Str(rc) = t {
                            Rc::make_mut(rc).push_str(&b);
                        }
                        Ok(())
                    })?;
                    return Ok(());
                }
                let bop = super::ops::compound_to_binary(cop);
                self.binary(bop, cur, rhs)?
            }
        };
        let old = if self.drop_types.is_empty() { None } else { place.read().ok() };
        place.write(new)?;
        if let Some(old) = old {
            self.drop_unreachable(&[old], &[])?;
        }
        Ok(())
    }

    fn exec_for(
        &mut self,
        pattern: &'static Pattern<'static>,
        iterable: &'static Expression<'static>,
        body: &'static [&'static Statement<'static>],
        label: Option<&'static str>,
    ) -> R {
        // ADR-0049: `for p in mut ps` (parsed as `&mut ps`) is the writing loop: the variable writes through to its
        // element, as the compiled `iter_mut` does; changing the variable of a by-value loop over a place is WJ0208
        if let Some(target) = Self::writing_loop_place(iterable) {
            if let Some(place) = self.resolve_place(target)? {
                if let Value::Vec(items) = place.read()? {
                    let n = items.len();
                    drop(items);
                    for i in 0..n {
                        let elem = place.proj(Proj::Index(i));
                        let item = elem.read()?;
                        if self.run_iteration_wb(pattern, item, body, label, Some(&elem))?.is_some() {
                            break;
                        }
                    }
                    return Ok(Value::Unit);
                }
            }
        }
        let raw = self.eval_raw(iterable)?;
        let src = self.for_source(raw)?;
        // lazy integer ranges
        if let Value::Range(r, ty) = &src {
            let (mut i, end, ty) = (r.0, r.1, *ty);
            while i < end {
                if self.run_iteration(pattern, Value::Int(i, ty), body, label)?.is_some() {
                    break;
                }
                i += 1;
            }
            return Ok(Value::Unit);
        }
        let src = if let Value::Native(_) = &src { Value::Iter(super::iter::as_iter(self, src)?) } else { src };
        if let Value::Iter(s) = &src {
            while let Some(item) = super::iter::next(self, s)? {
                if self.run_iteration(pattern, item, body, label)?.is_some() {
                    break;
                }
            }
            return Ok(Value::Unit);
        }
        let items = self.to_items(src)?;
        for item in items {
            if self.run_iteration(pattern, item, body, label)?.is_some() {
                break;
            }
        }
        Ok(Value::Unit)
    }

    /// What a `for` loop iterates, from its iterable's raw value. By-reference iteration (`for x in &mut v`, a
    /// parameter holding a reference): the items are references to the elements, so the loop sees them as they are
    /// when their turn comes and writes through them.
    pub(crate) fn for_source(&self, raw: Value) -> R {
        Ok(match raw {
            Value::Ref(p) => match p.read()? {
                Value::Vec(items) => Value::vec((0..items.len()).map(|i| Value::Ref(Box::new(p.proj(Proj::Index(i))))).collect()),
                Value::Map(m) => {
                    let items: Vec<Value> = m
                        .ordered_keys(self.hash_seed)
                        .into_iter()
                        .map(|k| Value::tuple(vec![k.clone(), Value::Ref(Box::new(p.proj(Proj::Key(k))))]))
                        .collect();
                    Value::vec(items)
                }
                other => other,
            },
            other => other,
        })
    }

    /// `Some(value)` when the loop must stop (`break`), `None` to keep iterating.
    fn run_iteration(&mut self, pattern: &'static Pattern<'static>, item: Value, body: &'static [&'static Statement<'static>], label: Option<&str>) -> R<Option<Value>> {
        self.run_iteration_wb(pattern, item, body, label, None)
    }

    /// `run_iteration`; with `elem`, the pattern's variables are stored back into that element when the body ends.
    fn run_iteration_wb(
        &mut self,
        pattern: &'static Pattern<'static>,
        item: Value,
        body: &'static [&'static Statement<'static>],
        label: Option<&str>,
        elem: Option<&Place>,
    ) -> R<Option<Value>> {
        self.push_scope();
        match pattern {
            Pattern::Identifier(n) | Pattern::MutBinding(n) => self.define(n.as_str(), item),
            Pattern::Wildcard => {}
            pat => {
                let mut binds = Vec::new();
                if !self.match_pattern(pat, &item, None, false, &mut binds) {
                    let _ = self.pop_scope(Ok(Value::Unit));
                    return Err(semantic("refutable pattern in `for`"));
                }
                for (n, v) in binds {
                    self.define(n, v);
                }
            }
        }
        // the bindings this `for` introduced, by slot: a later `let row = ..` in the body shadows the name but is
        // another binding, and must not be written back
        let bound: Vec<(&str, Slot)> = if elem.is_some() { loop_var_names(pattern).into_iter().filter_map(|n| self.lookup_var(n).map(|sl| (n, sl))).collect() } else { Vec::new() };
        let r = self.exec_stmts(body);
        if let (Some(elem), false) = (elem, matches!(&r, Err(Ctl::Err(_)))) {
            if let Some(new) = Self::rebuild_element(pattern, &elem.read()?, &bound) {
                elem.write(new)?;
            }
        }
        let r = self.pop_scope(r);
        loop_exit(r, label)
    }

    /// The element a loop pattern describes, from the current values of its variables' own slots (`None`: a
    /// pattern shape that has no write-back).
    fn rebuild_element(pat: &Pattern<'static>, old: &Value, bound: &[(&str, Slot)]) -> Option<Value> {
        match pat {
            Pattern::Identifier(n) | Pattern::MutBinding(n) => bound.iter().find(|(b, _)| *b == n.as_str()).map(|(_, sl)| sl.borrow().clone()),
            Pattern::Wildcard => Some(old.clone()),
            Pattern::Tuple(ps) => match old {
                Value::Tuple(vs) if vs.len() == ps.len() => {
                    ps.iter().zip(vs.iter()).map(|(p, v)| Self::rebuild_element(p, v, bound)).collect::<Option<Vec<_>>>().map(Value::tuple)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Materialize anything iterable.
    pub(crate) fn to_items(&mut self, v: Value) -> R<Vec<Value>> {
        match deref_value(v)? {
            Value::Vec(v) => Ok(v.to_vec()),
            Value::Range(r, ty) => {
                let (a, b) = *r;
                if b - a > 50_000_000 {
                    return Err(unsupported("materializing a range of more than 50M elements"));
                }
                Ok((a..b).map(|i| Value::Int(i, ty)).collect())
            }
            Value::Iter(s) => self.drain_iter(&s),
            n @ Value::Native(_) => {
                let s = super::iter::as_iter(self, n)?;
                self.drain_iter(&s)
            }
            Value::Map(m) => Ok(m.ordered(self.hash_seed).into_iter().map(|(k, v)| Value::tuple(vec![k.0.clone(), v.into_owned()])).collect()),
            Value::Set(m) => Ok(m.ordered_keys(self.hash_seed)),
            Value::Enum(e) if &*e.ty == "Option" => Ok(match &e.payload {
                Payload::Tuple(p) => p.clone(),
                _ => vec![],
            }),
            other => Err(semantic(format!("`{}` is not iterable", other.type_name()))),
        }
    }

    fn exec_match(
        &mut self,
        value: &'static Expression<'static>,
        arms: &'static [crate::parser::MatchArm<'static>],
    ) -> R {
        // scrutinee: keep a place when mutation through bindings is possible
        let mut by_ref = false;
        let mut place: Option<Place> = None;
        let v = if let Expression::Unary { op: crate::parser::UnaryOp::MutRef, operand, .. } = value {
            by_ref = true;
            place = self.resolve_place(operand)?;
            match &place {
                Some(p) => p.read()?,
                None => self.eval(operand)?,
            }
        } else if Self::is_place_expr(value) {
            let p = self.resolve_place(value)?;
            match p {
                Some(p) => {
                    // a place reached through a reference (&mut self / mutated param) binds by reference
                    by_ref = self.place_is_borrowed(value);
                    let v = p.read()?;
                    place = Some(p);
                    v
                }
                None => self.eval(value)?,
            }
        } else {
            let raw = self.eval_raw(value)?;
            match raw {
                Value::Ref(p) => {
                    by_ref = true;
                    let p = self.chase(*p)?;
                    let v = p.read()?;
                    place = Some(p);
                    v
                }
                other => other,
            }
        };
        let v = deref_value(v)?;
        for arm in arms {
            let mut binds = Vec::new();
            self.push_scope();
            if self.match_pattern(&arm.pattern, &v, place.as_ref(), by_ref, &mut binds) {
                for (n, b) in binds {
                    self.define(n, b);
                }
                if let Some(g) = arm.guard {
                    match self.eval(g) {
                        Ok(Value::Bool(true)) => {}
                        Ok(_) => {
                            let _ = self.pop_scope(Ok(Value::Unit));
                            continue;
                        }
                        Err(e) => {
                            return self.pop_scope(Err(e));
                        }
                    }
                }
                let r = self.eval_raw(arm.body);
                return self.pop_scope(r);
            }
            let _ = self.pop_scope(Ok(Value::Unit));
        }
        Err(panic_ctl(format!("no match arm matched value of type `{}`", v.type_name())))
    }

    /// True when the root variable of a place expression holds a `&mut` reference.
    fn place_is_borrowed(&self, e: &'static Expression<'static>) -> bool {
        match e {
            Expression::Identifier { name, .. } => self
                .lookup_var(name)
                .map(|s| matches!(&*s.borrow(), Value::Ref(_)))
                .unwrap_or(false),
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => self.place_is_borrowed(object),
            _ => false,
        }
    }
}

/// An assignment keeps the declared width of the old value when the new one is a bare literal.
pub(crate) fn retag(old: Value, new: Value) -> Value {
    match (&old, &new) {
        (Value::Int(_, ot), Value::Int(n, IntTy::Lit)) if *ot != IntTy::Lit && ot.fits(*n) => Value::Int(*n, *ot),
        (Value::Float(_, ot), Value::Float(n, FloatTy::Lit)) => Value::Float(if *ot == FloatTy::F32 { *n as f32 as f64 } else { *n }, *ot),
        (Value::Float(_, ot), Value::Int(n, IntTy::Lit)) => Value::Float(if *ot == FloatTy::F32 { *n as f32 as f64 } else { *n as f64 }, *ot),
        _ => new,
    }
}

/// Decide what a loop does with the result of one body execution.
/// `Ok(None)`: keep looping (normal completion, or a `continue` aimed at this loop).
/// `Ok(Some(v))`: stop with value `v` (a `break` aimed at this loop).
/// `Err(..)`: propagate (return, error, or a labeled `break`/`continue` aimed at an outer loop).
/// A jump without a label targets the innermost loop; a labeled jump targets the loop that
/// carries exactly that label.
pub(crate) fn loop_exit(r: R, my_label: Option<&str>) -> R<Option<Value>> {
    let mine = |l: &Option<String>| l.is_none() || l.as_deref() == my_label;
    match r {
        Ok(_) => Ok(None),
        Err(Ctl::Continue(label)) if mine(&label) => Ok(None),
        Err(Ctl::Break(b)) if mine(&b.0) => Ok(Some(b.1)),
        Err(e) => Err(e),
    }
}


/// The names a loop pattern binds (identifier and tuple shapes).
fn loop_var_names<'p>(p: &'p Pattern<'static>) -> Vec<&'p str> {
    match p {
        Pattern::Identifier(n) | Pattern::MutBinding(n) => vec![n.as_str()],
        Pattern::Tuple(ps) => ps.iter().flat_map(loop_var_names).collect(),
        _ => Vec::new(),
    }
}
