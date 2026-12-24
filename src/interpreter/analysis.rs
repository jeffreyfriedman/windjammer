//! Inferred-ownership analysis: which parameters does a function body mutate?
//!
//! Windjammer infers `&mut` for parameters the body mutates; the interpreter mirrors that by
//! passing a `&mut` reference to the caller's place for exactly those parameters.

use super::engine::{FuncDef, Interpreter};
use super::call::Resolved;
use crate::parser::{EnumPatternBinding, Expression, Pattern, Statement, Type, UnaryOp};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Names the body mutates (`all`), names it only reassigns whole with `=` (`rebound`), and names it passes to a method
/// some but not every user type's version of which mutates (`asked`).
#[derive(Default)]
struct Muts {
    all: HashSet<&'static str>,
    rebound: HashSet<&'static str>,
    asked: HashSet<&'static str>,
}

impl Muts {
    fn insert(&mut self, n: &'static str) {
        self.all.insert(n);
    }
    fn contains(&self, n: &str) -> bool {
        self.all.contains(n)
    }
}

/// The answer for one function: its inferred `&mut` parameters and whether it mutates `self`.
type MutFacts = (Rc<Vec<bool>>, bool);

/// Fixpoint state of the mutation analysis over call-graph cycles. A function that calls back into one still being
/// analyzed (`f -> g -> f`) sees that function's PROVISIONAL answer (starts as "mutates nothing"); the cycle's root
/// re-runs until its own answer stops changing, and no member that depended on an in-progress function is cached early.
#[derive(Default)]
pub(crate) struct MutScc {
    stack: Vec<usize>,
    prov: HashMap<usize, MutFacts>,
    /// answers that depend on an in-progress function: (function, answer, lowest stack index depended on)
    tmp: HashMap<usize, (Rc<FuncDef>, MutFacts, usize)>,
    low: usize,
}

/// Mutation facts of `f`, cached on the `FuncDef` once final (never while they still depend on an open cycle).
pub fn solve(it: &mut Interpreter, f: &Rc<FuncDef>) -> MutFacts {
    if let Some(m) = f.mutated.get() {
        return (m.clone(), f.self_mutated.get().copied().unwrap_or(false));
    }
    let key = Rc::as_ptr(f) as usize;
    if let Some(i) = it.mut_scc.stack.iter().position(|k| *k == key) {
        it.mut_scc.low = it.mut_scc.low.min(i);
        return it.mut_scc.prov.get(&key).cloned().unwrap_or_else(|| (Rc::new(vec![false; f.params.len()]), false));
    }
    if let Some((_, r, l)) = it.mut_scc.tmp.get(&key) {
        let (r, l) = (r.clone(), *l);
        it.mut_scc.low = it.mut_scc.low.min(l);
        return r;
    }
    let depth = it.mut_scc.stack.len();
    let saved_low = it.mut_scc.low;
    it.mut_scc.stack.push(key);
    let (res, low) = loop {
        it.mut_scc.low = usize::MAX;
        let (params, self_mut) = analyze(it, f);
        let res: MutFacts = (Rc::new(params), self_mut);
        let low = it.mut_scc.low;
        let assumed = it.mut_scc.prov.get(&key).cloned().unwrap_or_else(|| (Rc::new(vec![false; f.params.len()]), false));
        if low == depth && assumed != res {
            it.mut_scc.prov.insert(key, res);
            it.mut_scc.tmp.clear();
            continue;
        }
        break (res, low);
    };
    it.mut_scc.stack.pop();
    it.mut_scc.prov.remove(&key);
    if low >= depth {
        // f depends on no open ancestor: final, and so is every cached member of its cycle
        let done: Vec<usize> = it.mut_scc.tmp.iter().filter(|(_, (_, _, l))| *l >= depth).map(|(k, _)| *k).collect();
        for k in done {
            if let Some((g, r, _)) = it.mut_scc.tmp.remove(&k) {
                let _ = g.mutated.set(r.0);
                let _ = g.self_mutated.set(r.1);
            }
        }
        let _ = f.mutated.set(res.0.clone());
        let _ = f.self_mutated.set(res.1);
        it.mut_scc.low = saved_low;
    } else {
        it.mut_scc.tmp.insert(key, (f.clone(), res.clone(), low));
        it.mut_scc.low = saved_low.min(low);
    }
    res
}

pub fn analyze(it: &mut Interpreter, f: &Rc<FuncDef>) -> (Vec<bool>, bool) {
    let mut set = Muts::default();
    for s in f.body {
        scan_stmt(it, f.module, s, &mut set);
    }
    let mut out = Vec::new();
    for p in f.params.iter().filter(|p| p.name != "self") {
        let by_type = matches!(p.type_, Type::MutableReference(_));
        let name = p.name.as_str();
        // only reassigned whole (`slot = f(slot)`): a scalar is the caller's, by the analyzer's own predicate; the compiler
        // takes some other such parameters by value, so its own decision answers (test-only mutant `paramassign`,
        // debug builds: a reassigned scalar is the callee's copy)
        let mutated = set.contains(name)
            || (set.rebound.contains(name)
                && if crate::analyzer::written_params::is_shared_scalar_formal(p) {
                    !(cfg!(debug_assertions) && it.jit_mutant.as_deref() == Some("paramassign"))
                } else {
                    it.compiled_mut_ref(f, name).unwrap_or(true)
                })
            || set.asked.contains(name) && it.compiled_mut_ref(f, name).unwrap_or(true);
        // a `mut` parameter is an owned local copy (Rust: by value); only inferred `&mut` writes through
        out.push(by_type || (!p.is_mutable && mutated));
    }
    // `self = value` changes the caller's value as `self.field = value` does: both compile to `&mut self`. A method that
    // gives its receiver away (returns or stores `self`) compiles to an owned `self`, so its writes stay in its own copy.
    // A receiver declared `&mut self` (a trait's contract) is always the caller's.
    let writes = set.contains("self") || set.rebound.contains("self");
    (out, super::receiver::declared_mut(it, f) || writes && !super::receiver::gives_self_away(it, f))
}

fn root(e: &'static Expression<'static>) -> Option<&'static str> {
    match e {
        Expression::Identifier { name, .. } => Some(name.as_str()),
        Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => root(object),
        Expression::Unary { op: UnaryOp::Deref | UnaryOp::MutRef | UnaryOp::Ref, operand, .. } => root(operand),
        Expression::MethodCall { object, method, .. }
            if matches!(
                method.as_str(),
                "get_mut" | "iter_mut" | "last_mut" | "first_mut" | "unwrap" | "expect" | "entry" | "or_insert" | "or_insert_with" | "or_default" | "as_mut" | "borrow_mut" | "values_mut"
            ) =>
        {
            root(object)
        }
        _ => None,
    }
}

fn pattern_has_ref_mut(p: &Pattern<'static>) -> bool {
    match p {
        Pattern::RefMut(_) => true,
        Pattern::Tuple(ps) | Pattern::Or(ps) => ps.iter().any(pattern_has_ref_mut),
        Pattern::Reference(i) => pattern_has_ref_mut(i),
        Pattern::EnumVariant(_, b) => match b {
            EnumPatternBinding::Tuple(ps) => ps.iter().any(pattern_has_ref_mut),
            EnumPatternBinding::Struct(fs, _) => fs.iter().any(|(_, p)| pattern_has_ref_mut(p)),
            _ => false,
        },
        _ => false,
    }
}

fn scan_stmt(it: &mut Interpreter, module: usize, s: &'static Statement<'static>, out: &mut Muts) {
    match s {
        Statement::Let { value, else_block, .. } => {
            scan_expr(it, module, value, out);
            if let Some(b) = else_block {
                for x in b {
                    scan_stmt(it, module, x, out);
                }
            }
        }
        Statement::Const { value, .. } | Statement::Static { value, .. } => scan_expr(it, module, value, out),
        Statement::Assignment { target, value, compound_op, .. } => {
            match (target, compound_op) {
                (Expression::Identifier { name, .. }, None) => {
                    out.rebound.insert(name.as_str());
                }
                _ => {
                    if let Some(r) = root(target) {
                        out.insert(r);
                    }
                }
            }
            scan_expr(it, module, target, out);
            scan_expr(it, module, value, out);
        }
        Statement::Return { value, .. } => {
            if let Some(v) = value {
                scan_expr(it, module, v, out);
            }
        }
        Statement::Expression { expr, .. } => scan_expr(it, module, expr, out),
        Statement::If { condition, then_block, else_block, .. } => {
            scan_expr(it, module, condition, out);
            for x in then_block {
                scan_stmt(it, module, x, out);
            }
            if let Some(b) = else_block {
                for x in b {
                    scan_stmt(it, module, x, out);
                }
            }
        }
        Statement::Match { value, arms, .. } => {
            scan_expr(it, module, value, out);
            if arms.iter().any(|a| pattern_has_ref_mut(&a.pattern)) {
                if let Some(r) = root(value) {
                    out.insert(r);
                }
            }
            for a in arms {
                if let Some(g) = a.guard {
                    scan_expr(it, module, g, out);
                }
                scan_expr(it, module, a.body, out);
            }
        }
        Statement::For { iterable, body, .. } => {
            // ADR-0049: only `for p in mut v` (`&mut v`, counted by scan_expr) changes the collection
            scan_expr(it, module, iterable, out);
            for x in body {
                scan_stmt(it, module, x, out);
            }
        }
        Statement::Loop { body, .. } => {
            for x in body {
                scan_stmt(it, module, x, out);
            }
        }
        Statement::While { condition, body, .. } => {
            scan_expr(it, module, condition, out);
            for x in body {
                scan_stmt(it, module, x, out);
            }
        }
        Statement::Defer { statement, .. } => scan_stmt(it, module, statement, out),
        Statement::Break { value: Some(v), .. } => scan_expr(it, module, v, out),
        Statement::Break { .. } | Statement::Continue { .. } | Statement::Use { .. } => {}
    }
}

/// A user method of this name writes its receiver.
fn writes_receiver(it: &mut Interpreter, method: &str) -> bool {
    let cands: Vec<Rc<FuncDef>> = it.methods.iter().filter(|((_, m), _)| m == method).map(|(_, f)| f.clone()).collect();
    cands.iter().any(|g| it.self_mutation(g))
}

fn scan_expr(it: &mut Interpreter, module: usize, e: &'static Expression<'static>, out: &mut Muts) {
    match e {
        Expression::Literal { .. } | Expression::Identifier { .. } => {}
        Expression::Binary { left, right, .. } => {
            scan_expr(it, module, left, out);
            scan_expr(it, module, right, out);
        }
        Expression::Unary { op, operand, .. } => {
            if *op == UnaryOp::MutRef {
                if let Some(r) = root(operand) {
                    out.insert(r);
                }
            }
            scan_expr(it, module, operand, out);
        }
        Expression::Call { function, arguments, .. } => {
            scan_expr(it, module, function, out);
            for (_, a) in arguments {
                scan_expr(it, module, a, out);
            }
            if let Expression::Identifier { name, .. } = function {
                let segs: Vec<&str> = name.split("::").collect();
                if let Ok(Some(Resolved::Func(g))) = it.resolve_in(module, &segs) {
                    let gm = it.param_mutation(&g);
                    let has_self = g.params.first().map(|p| p.name == "self").unwrap_or(false);
                    let offset = if has_self { 1 } else { 0 };
                    for (i, (_, a)) in arguments.iter().enumerate() {
                        let mutated = if i < offset { it.self_mutation(&g) } else { gm.get(i - offset).copied().unwrap_or(false) };
                        if mutated {
                            if let Some(r) = root(a) {
                                out.insert(r);
                            }
                        }
                    }
                } else if let ([.., method], Some((_, receiver))) = (segs.as_slice(), arguments.first()) {
                    // `Trait::method(x, ..)` is `x.method(..)`
                    if let Some(r) = root(receiver).filter(|_| it.trait_of_path(module, &segs).is_some() && writes_receiver(it, method)) {
                        out.insert(r);
                    }
                }
            }
        }
        Expression::MethodCall { object, method, arguments, .. } => {
            scan_expr(it, module, object, out);
            for (_, a) in arguments {
                scan_expr(it, module, a, out);
            }
            if arguments.iter().any(|(_, a)| root(a).is_some()) {
                let cands: Vec<Rc<FuncDef>> = it.methods.iter().filter(|((_, m), _)| m == method).map(|(_, f)| f.clone()).collect();
                let writes: Vec<Rc<Vec<bool>>> = cands.iter().map(|g| it.param_mutation(g)).collect();
                for (i, (_, a)) in arguments.iter().enumerate() {
                    let writers = writes.iter().filter(|w| w.get(i) == Some(&true)).count();
                    if let Some(r) = root(a).filter(|_| writers > 0) {
                        if writers == writes.len() {
                            out.insert(r);
                        } else {
                            out.asked.insert(r);
                        }
                    }
                }
            }
            if let Some(r) = root(object) {
                let mutating = it.builtins.is_mutating_name(method) || writes_receiver(it, method);
                if mutating {
                    out.insert(r);
                }
            }
        }
        Expression::FieldAccess { object, .. } => scan_expr(it, module, object, out),
        Expression::StructLiteral { fields, .. } => {
            for (_, v) in fields {
                scan_expr(it, module, v, out);
            }
        }
        Expression::MapLiteral { pairs, .. } => {
            for (k, v) in pairs {
                scan_expr(it, module, k, out);
                scan_expr(it, module, v, out);
            }
        }
        Expression::Range { start, end, .. } => {
            scan_expr(it, module, start, out);
            scan_expr(it, module, end, out);
        }
        Expression::Closure { body, .. } => scan_expr(it, module, body, out),
        Expression::Cast { expr, .. }
        | Expression::TryOp { expr, .. }
        | Expression::Await { expr, .. }
        | Expression::AsyncCall { expr, .. }
        | Expression::SpawnCall { expr, .. }
        | Expression::Scope { body: expr, .. } => scan_expr(it, module, expr, out),
        Expression::Select { arms, .. } => {
            for a in arms {
                if let Some(s) = a.source {
                    scan_expr(it, module, s, out);
                }
                scan_expr(it, module, a.body, out);
            }
        }
        Expression::Index { object, index, .. } => {
            scan_expr(it, module, object, out);
            scan_expr(it, module, index, out);
        }
        Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
            for x in elements {
                scan_expr(it, module, x, out);
            }
        }
        Expression::MacroInvocation { args, .. } => {
            for a in args {
                scan_expr(it, module, a, out);
            }
        }
        Expression::Block { statements, .. } => {
            for s in statements {
                scan_stmt(it, module, s, out);
            }
        }
    }
}
