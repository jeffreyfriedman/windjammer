//! Flatten expression-position control flow into statements.
//!
//! After this pass no `PK::If`, `PK::Match`, `PK::Block` or `PK::Try` remains inside an
//! expression and no `PBlock` carries a tail: emitters only deal with pure expression trees plus
//! statements. Evaluation order is preserved by spilling already-evaluated operands to temporaries
//! whenever a later operand needs hoisted statements.

use super::env::StdSurface;
use super::ir::*;
use super::ty::Ty;
use super::visit::children_mut;

pub fn flatten_module(m: &mut PModule) {
    let mut f = Flatten { n: 0 };
    for func in m.fns.iter_mut() {
        f.func(func);
    }
    for s in m.structs.iter_mut() {
        s.methods.iter_mut().for_each(|func| f.func(func));
    }
    for e in m.enums.iter_mut() {
        e.methods.iter_mut().for_each(|func| f.func(func));
    }
    for t in m.traits.iter_mut() {
        t.methods.iter_mut().for_each(|func| f.func(func));
    }
    for c in m.consts.iter_mut() {
        let mut pre = Vec::new();
        let v = std::mem::replace(&mut c.value, PExpr::unit());
        c.value = f.expr(v, &mut pre);
        if !pre.is_empty() {
            let ty = c.value.ty.clone();
            let tail = std::mem::replace(&mut c.value, PExpr::unit());
            c.value = PExpr::new(ty, PK::Block(PBlock { stmts: pre, tail: Some(tail) }));
        }
    }
}

struct Flatten {
    n: usize,
}

#[derive(Clone)]
enum Sink {
    Return,
    Discard,
    Assign(String),
}

fn local(name: &str, ty: &Ty) -> PExpr {
    PExpr::new(ty.clone(), PK::Local(name.to_string()))
}

fn is_place_or_trivial(e: &PExpr) -> bool {
    match &*e.kind {
        PK::Int(_) | PK::Float(_) | PK::Bool(_) | PK::Str(_) | PK::Char(_) | PK::Unit | PK::Local(_) | PK::FnRef(_) | PK::None => true,
        PK::Field(a, _) | PK::TupleIdx(a, _) => is_place_or_trivial(a),
        PK::Index(a, b) => is_place_or_trivial(a) && is_place_or_trivial(b),
        PK::Copy(a) => is_place_or_trivial(a),
        _ => false,
    }
}

/// Can working out `e` run code that changes something, so that when and how often it runs matters?
fn calls(e: &mut PExpr) -> bool {
    let here = match &*e.kind {
        PK::Call { .. } | PK::StaticCall { .. } | PK::CallValue { .. } | PK::StdCall { .. } | PK::Print { .. } => true,
        // A std method is no call only when its declaration (`std/rust_core.wji`) says it reads its receiver and takes no function
        // value. Any other method, a program's own included, and a std method without a declared fact, may change something.
        PK::Method { recv, name, res: Resolution::Builtin, .. } => !StdSurface::shared().reads_without_calling(&recv.ty, name),
        PK::Method { .. } => true,
        _ => false,
    };
    here || children_mut(&mut e.kind).into_iter().any(calls)
}

/// Is `name` used in `e`, or can a function value called in `e` reach it? (A called function value may capture it.)
fn mentions(e: &mut PExpr, name: &str) -> bool {
    matches!(&*e.kind, PK::Local(n) if n == name) || matches!(&*e.kind, PK::CallValue { .. }) || children_mut(&mut e.kind).into_iter().any(|c| mentions(c, name))
}

impl Flatten {
    fn fresh(&mut self, base: &str) -> String {
        self.n += 1;
        format!("{base}__{}", self.n)
    }

    fn func(&mut self, f: &mut PFn) {
        if let Some(body) = f.body.take() {
            let sink = if f.ret == Ty::Unit { Sink::Discard } else { Sink::Return };
            f.body = Some(PBlock { stmts: self.block(body, sink), tail: None });
        }
    }

    fn block(&mut self, b: PBlock, sink: Sink) -> Vec<PStmt> {
        let mut out = Vec::new();
        for s in b.stmts {
            out.extend(self.stmt(s));
        }
        if let Some(t) = b.tail {
            let mut pre = Vec::new();
            let e = self.expr(t, &mut pre);
            out.extend(pre);
            out.extend(self.finish(e, sink));
        }
        out
    }

    fn finish(&mut self, e: PExpr, sink: Sink) -> Vec<PStmt> {
        let valued = e.ty != Ty::Unit && !matches!(&*e.kind, PK::Panic(_));
        match sink {
            Sink::Return if valued => vec![PStmt::Return(Some(e))],
            Sink::Assign(t) if valued => vec![PStmt::Assign { target: local(&t, &e.ty), op: None, value: e }],
            _ => {
                if matches!(&*e.kind, PK::Unit) {
                    vec![]
                } else {
                    vec![PStmt::Expr(e)]
                }
            }
        }
    }

    fn stmts(&mut self, ss: Vec<PStmt>) -> Vec<PStmt> {
        ss.into_iter().flat_map(|s| self.stmt(s)).collect()
    }

    fn stmt(&mut self, s: PStmt) -> Vec<PStmt> {
        let mut pre = Vec::new();
        let main = match s {
            PStmt::Let { name, ty, mutable, init } => PStmt::Let { name, ty, mutable, init: init.map(|e| self.expr(e, &mut pre)) },
            PStmt::LetPat { pat, init, els } => PStmt::LetPat { pat, init: self.expr(init, &mut pre), els: els.map(|b| self.stmts(b)) },
            PStmt::Assign { target, op, value } => self.assign(target, op, value, &mut pre),
            PStmt::Expr(e) => {
                let e = self.expr(e, &mut pre);
                if matches!(&*e.kind, PK::Unit) {
                    return pre;
                }
                PStmt::Expr(e)
            }
            PStmt::If { cond, then, els } => PStmt::If { cond: self.expr(cond, &mut pre), then: self.stmts(then), els: self.stmts(els) },
            PStmt::While { cond, body } => return self.while_loop(cond, body),
            PStmt::Loop { body } => PStmt::Loop { body: self.stmts(body) },
            PStmt::Block(b) => PStmt::Block(self.stmts(b)),
            PStmt::ForRange { var, start, end, inclusive, body } => {
                let (start, end) = (self.expr(start, &mut pre), self.expr(end, &mut pre));
                PStmt::ForRange { var, start, end, inclusive, body: self.stmts(body) }
            }
            PStmt::ForIn { pat, iter, body, by_mut } => PStmt::ForIn { pat, iter: self.expr(iter, &mut pre), body: self.stmts(body), by_mut },
            PStmt::Match { scrutinee, arms } => {
                let scrutinee = self.expr(scrutinee, &mut pre);
                PStmt::Match { scrutinee, arms: self.arms(arms, Sink::Discard) }
            }
            PStmt::Return(e) => PStmt::Return(e.map(|e| self.expr(e, &mut pre))),
            PStmt::Defer(inner) => {
                let mut v = self.stmt(*inner);
                PStmt::Defer(Box::new(if v.len() == 1 { v.remove(0) } else { PStmt::Block(v) }))
            }
            PStmt::Labeled { label, stmt } => {
                // Hoisted pre-statements stay outside; the label stays on the loop itself.
                let mut inner = self.stmt(*stmt);
                let last = inner.pop().expect("labeled statement lowers to at least one statement");
                inner.push(PStmt::Labeled { label, stmt: Box::new(last) });
                return inner;
            }
            other @ (PStmt::Break | PStmt::Continue | PStmt::BreakTo(_) | PStmt::ContinueTo(_)) => other,
        };
        pre.push(main);
        pre
    }

    /// `place = value` and `place op= value`: the value is worked out first, then the place, each once. The emitters
    /// print a compound target twice (read, then write) and JavaScript and Go work out the place first, so a value or
    /// a key that calls something goes to a temporary.
    fn assign(&mut self, target: PExpr, op: Option<BinKind>, value: PExpr, pre: &mut Vec<PStmt>) -> PStmt {
        let mut value = self.expr(value, pre);
        let mut place_pre = Vec::new();
        let mut target = self.expr(target, &mut place_pre);
        let place_calls = !place_pre.is_empty() || calls(&mut target);
        let reads_after = match &*target.kind {
            PK::Local(n) => op.is_some() && mentions(&mut value, n),
            _ => true,
        };
        if place_calls || (reads_after && calls(&mut value)) {
            self.spill(&mut value, "r", pre);
        }
        pre.extend(place_pre);
        if place_calls {
            self.keys_once(&mut target, pre);
        }
        PStmt::Assign { target, op, value }
    }

    /// Move the keys of a place that call something to temporaries, outermost object first.
    fn keys_once(&mut self, place: &mut PExpr, pre: &mut Vec<PStmt>) {
        match &mut *place.kind {
            PK::Field(a, _) | PK::TupleIdx(a, _) | PK::Copy(a) => self.keys_once(a, pre),
            PK::Index(a, k) => {
                self.keys_once(a, pre);
                if calls(k) {
                    self.spill(k, "k", pre);
                }
            }
            _ => {}
        }
    }

    /// Replace `e` by a temporary that holds it (a literal, or a value without a type, stays).
    fn spill(&mut self, e: &mut PExpr, base: &str, pre: &mut Vec<PStmt>) {
        let literal = matches!(&*e.kind, PK::Int(_) | PK::Float(_) | PK::Bool(_) | PK::Str(_) | PK::Char(_) | PK::Unit | PK::FnRef(_) | PK::Panic(_));
        if literal || e.ty == Ty::Unit || e.ty.is_unknown() {
            return;
        }
        let t = self.fresh(base);
        let ty = e.ty.clone();
        let init = std::mem::replace(e, local(&t, &ty));
        pre.push(PStmt::Let { name: t, ty, mutable: false, init: Some(init) });
    }

    fn while_loop(&mut self, cond: PExpr, body: Vec<PStmt>) -> Vec<PStmt> {
        let mut pre = Vec::new();
        let c = self.expr(cond, &mut pre);
        let body = self.stmts(body);
        if pre.is_empty() {
            return vec![PStmt::While { cond: c, body }];
        }
        let not = PExpr::new(Ty::Bool, PK::Unary(UnKind::Not, c));
        let mut inner = pre;
        inner.push(PStmt::If { cond: not, then: vec![PStmt::Break], els: vec![] });
        inner.extend(body);
        vec![PStmt::Loop { body: inner }]
    }

    fn arms(&mut self, arms: Vec<PArm>, sink: Sink) -> Vec<PArm> {
        arms.into_iter()
            .map(|a| PArm { pat: a.pat, guard: a.guard, body: PBlock { stmts: self.block(a.body, sink.clone()), tail: None } })
            .collect()
    }

    /// Flatten operands left to right, spilling earlier ones when a later one hoists statements.
    fn operands(&mut self, mut kids: Vec<&mut PExpr>, pre: &mut Vec<PStmt>) {
        for i in 0..kids.len() {
            let taken = std::mem::replace(&mut *kids[i], PExpr::unit());
            let mut local_pre = Vec::new();
            let v = self.expr(taken, &mut local_pre);
            if !local_pre.is_empty() {
                for k in kids.iter_mut().take(i) {
                    if !is_place_or_trivial(k) {
                        let t = self.fresh("t");
                        let ty = k.ty.clone();
                        let old = std::mem::replace(&mut **k, local(&t, &ty));
                        pre.push(PStmt::Let { name: t, ty, mutable: false, init: Some(old) });
                    }
                }
                pre.extend(local_pre);
            }
            *kids[i] = v;
        }
    }

    fn expr(&mut self, mut e: PExpr, pre: &mut Vec<PStmt>) -> PExpr {
        let line = e.line;
        let ty = e.ty.clone();
        let kind = std::mem::replace(&mut *e.kind, PK::Unit);
        match kind {
            PK::If { cond, then, els } => self.if_expr(cond, then, els, &ty, pre),
            PK::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, &ty, pre),
            PK::Block(b) => {
                for s in b.stmts {
                    pre.extend(self.stmt(s));
                }
                match b.tail {
                    Some(t) => self.expr(t, pre),
                    None => PExpr::unit(),
                }
            }
            PK::Try { expr, fn_ret, conv } => self.try_expr(expr, fn_ret, conv, &ty, pre),
            PK::Binary(op @ (BinKind::And | BinKind::Or), l, r) => self.short_circuit(op, l, r, pre),
            PK::Closure { params, ret, body } => {
                let sink = if ret == Ty::Unit { Sink::Discard } else { Sink::Return };
                let stmts = self.block(body, sink);
                PExpr::new(ty, PK::Closure { params, ret, body: PBlock { stmts, tail: None } }).at(line)
            }
            mut other => {
                let kids = children_mut(&mut other);
                self.operands(kids, pre);
                PExpr::new(ty, other).at(line)
            }
        }
    }

    fn temp_decl(&mut self, ty: &Ty, pre: &mut Vec<PStmt>) -> Option<String> {
        if *ty == Ty::Unit || ty.is_unknown() {
            return None;
        }
        let t = self.fresh("v");
        pre.push(PStmt::Let { name: t.clone(), ty: ty.clone(), mutable: true, init: None });
        Some(t)
    }

    fn if_expr(&mut self, cond: PExpr, then: PBlock, els: PBlock, ty: &Ty, pre: &mut Vec<PStmt>) -> PExpr {
        let c = self.expr(cond, pre);
        let tmp = self.temp_decl(ty, pre);
        let sink = tmp.clone().map(Sink::Assign).unwrap_or(Sink::Discard);
        let (t, e) = (self.block(then, sink.clone()), self.block(els, sink));
        pre.push(PStmt::If { cond: c, then: t, els: e });
        tmp.map(|t| local(&t, ty)).unwrap_or_else(PExpr::unit)
    }

    fn match_expr(&mut self, scrutinee: PExpr, arms: Vec<PArm>, ty: &Ty, pre: &mut Vec<PStmt>) -> PExpr {
        let s = self.expr(scrutinee, pre);
        let tmp = self.temp_decl(ty, pre);
        let sink = tmp.clone().map(Sink::Assign).unwrap_or(Sink::Discard);
        let arms = self.arms(arms, sink);
        pre.push(PStmt::Match { scrutinee: s, arms });
        tmp.map(|t| local(&t, ty)).unwrap_or_else(PExpr::unit)
    }

    fn short_circuit(&mut self, op: BinKind, l: PExpr, r: PExpr, pre: &mut Vec<PStmt>) -> PExpr {
        let l = self.expr(l, pre);
        let mut local_pre = Vec::new();
        let r = self.expr(r, &mut local_pre);
        if local_pre.is_empty() {
            return PExpr::new(Ty::Bool, PK::Binary(op, l, r));
        }
        let t = self.fresh("b");
        pre.push(PStmt::Let { name: t.clone(), ty: Ty::Bool, mutable: true, init: Some(l) });
        let guard = if op == BinKind::And { local(&t, &Ty::Bool) } else { PExpr::new(Ty::Bool, PK::Unary(UnKind::Not, local(&t, &Ty::Bool))) };
        local_pre.push(PStmt::Assign { target: local(&t, &Ty::Bool), op: None, value: r });
        pre.push(PStmt::If { cond: guard, then: local_pre, els: vec![] });
        local(&t, &Ty::Bool)
    }

    fn try_expr(&mut self, inner: PExpr, fn_ret: Ty, conv: Option<(String, String)>, ty: &Ty, pre: &mut Vec<PStmt>) -> PExpr {
        let v = self.expr(inner, pre);
        let t = self.fresh("q");
        let vty = v.ty.clone();
        pre.push(PStmt::Let { name: t.clone(), ty: vty.clone(), mutable: false, init: Some(v) });
        let err_name = self.fresh("e");
        let (pat, ret) = match &vty {
            Ty::Option(_) => (PPat::None, PExpr::new(fn_ret.clone(), PK::None)),
            Ty::Result(_, et) => {
                let mut e = local(&err_name, et);
                if let (Some((owner, name)), Ty::Result(_, to)) = (conv, &fn_ret) {
                    e = PExpr::new((**to).clone(), PK::StaticCall { owner, name, args: vec![e] });
                }
                (PPat::Err(Box::new(PPat::Bind { name: err_name.clone(), mutable: false })), PExpr::new(fn_ret.clone(), PK::Err(e)))
            }
            _ => (PPat::Wild, PExpr::unit()),
        };
        let early = PArm { pat, guard: None, body: PBlock::of(vec![PStmt::Return(Some(ret))]) };
        let rest = PArm { pat: PPat::Wild, guard: None, body: PBlock::default() };
        pre.push(PStmt::Match { scrutinee: local(&t, &vty), arms: vec![early, rest] });
        PExpr::new(ty.clone(), PK::Method { recv: local(&t, &vty), name: "unwrap".into(), args: vec![], res: Resolution::Builtin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(recv_ty: Ty, name: &str, res: Resolution) -> PExpr {
        PExpr::new(Ty::usize(), PK::Method { recv: PExpr::new(recv_ty, PK::Local("c".into())), name: name.into(), args: vec![], res })
    }

    #[test]
    fn a_std_method_declared_to_only_read_is_no_call() {
        assert!(!calls(&mut method(Ty::Vec(Box::new(Ty::Str)), "len", Resolution::Builtin)));
        assert!(!calls(&mut method(Ty::Vec(Box::new(Ty::Str)), "is_empty", Resolution::Builtin)));
    }

    /// A panic is an effect: a std method that changes nothing but may fail (`unwrap`, `expect`, an integer method that
    /// can overflow) is a call, because only a method declared `@cannot_fail` is a read.
    #[test]
    fn a_std_method_that_may_fail_is_a_call() {
        let opt = Ty::Option(Box::new(Ty::i64()));
        let res = Ty::Result(Box::new(Ty::i64()), Box::new(Ty::Str));
        assert!(calls(&mut method(
            opt.clone(),
            "unwrap",
            Resolution::Builtin
        )));
        assert!(calls(&mut method(
            res.clone(),
            "unwrap",
            Resolution::Builtin
        )));
        assert!(calls(&mut method(
            res.clone(),
            "unwrap_err",
            Resolution::Builtin
        )));
        assert!(!calls(&mut method(opt, "is_some", Resolution::Builtin)));
        assert!(!calls(&mut method(res, "is_ok", Resolution::Builtin)));
    }

    /// SPEC-EXEC-011: in `m[k] += o.unwrap()` the value is worked out before the place is read, so with a missing key and
    /// a `None` the program stops with the unwrap's panic, not the missing key's (conformance 187). The value is spilled.
    #[test]
    fn a_compound_map_write_whose_value_may_fail_spills_the_value() {
        let map = PExpr::new(
            Ty::Map(Box::new(Ty::Str), Box::new(Ty::i64())),
            PK::Local("m".into()),
        );
        let target = PExpr::new(
            Ty::i64(),
            PK::Index(map, PExpr::new(Ty::Str, PK::Local("k".into()))),
        );
        let value = method(
            Ty::Option(Box::new(Ty::i64())),
            "unwrap",
            Resolution::Builtin,
        );
        let mut f = Flatten { n: 0 };
        let mut pre = Vec::new();
        let stmt = f.assign(target, Some(BinKind::Add), value, &mut pre);
        assert!(
            matches!(&stmt, PStmt::Assign { value, .. } if matches!(&*value.kind, PK::Local(n) if n.starts_with("r__"))),
            "{stmt:?}"
        );
        assert!(
            pre.iter()
                .any(|s| matches!(s, PStmt::Let { name, .. } if name.starts_with("r__"))),
            "{pre:?}"
        );
    }

    #[test]
    fn a_std_method_declared_to_change_its_receiver_is_a_call() {
        assert!(calls(&mut method(Ty::Vec(Box::new(Ty::Str)), "pop", Resolution::Builtin)));
    }

    /// A program's own `len` that counts its calls is a call, whatever std methods are called `len`. The name list this
    /// replaced took any `Builtin` method named `len` for a read: a `len` with no std declaration for its receiver (here a
    /// program type) was spilled by neither place nor value. It is a call now, because no declaration says it reads.
    #[test]
    fn a_method_named_len_with_a_side_effect_is_a_call() {
        let own = Ty::Adt("Counter".into(), vec![]);
        assert!(calls(&mut method(own.clone(), "len", Resolution::User { owner: "Counter".into() })));
        assert!(calls(&mut method(own, "len", Resolution::Builtin)));
    }

    #[test]
    fn an_assignment_whose_key_runs_a_method_named_len_spills_the_value() {
        let counter = || method(Ty::Adt("Counter".into(), vec![]), "len", Resolution::Builtin);
        let target = PExpr::new(Ty::usize(), PK::Index(PExpr::new(Ty::Vec(Box::new(Ty::usize())), PK::Local("v".into())), counter()));
        let mut f = Flatten { n: 0 };
        let mut pre = Vec::new();
        let stmt = f.assign(target, None, counter(), &mut pre);
        assert!(matches!(&stmt, PStmt::Assign { value, .. } if matches!(&*value.kind, PK::Local(n) if n.starts_with("r__"))), "{stmt:?}");
        assert!(pre.iter().any(|s| matches!(s, PStmt::Let { name, .. } if name.starts_with("r__"))), "{pre:?}");
    }
}
