//! Functions used as values: which functions a local, a `const` or an expression can hold.
//!
//! `let f = std::fs::write` names a function without calling it. The walk records every such name as an [`FnRef`], and
//! for each local the functions its value can come from: a call through the local then says what it may reach
//! ([`CallResolution::held`]), without following the value itself.

use std::collections::{HashMap, HashSet};

use super::def::{DefId, DefKind, DefTable};
use super::res::{CallResolution, FnRef, Res};

/// What a local can hold, as far as the function's own text says.
#[derive(Debug, Clone, Default)]
pub struct Held {
    pub fns: Vec<FnRef>,
    /// It was read out of a field, an element or a collection that the text names no function for.
    pub open: bool,
}

/// What a local can hold while its body is walked: places in [`Values::fns`], ascending, each once.
#[derive(Debug, Clone, Default)]
pub struct Holds {
    pub fns: Vec<u32>,
    pub open: bool,
}

/// The function values of one body, while it is walked.
#[derive(Default)]
pub struct Values {
    /// Per scope, like the walk's locals.
    scopes: Vec<HashMap<String, Holds>>,
    /// Every function the body names, once. A local built from others again and again (`all = all + more`) then holds each
    /// of them once, however often the text mentions it.
    fns: Vec<FnRef>,
    /// Where a name stands in `fns`.
    places: HashMap<String, Vec<u32>>,
    /// Every function named so far, in order. What an expression can hold is what was named while it was walked.
    named: Vec<u32>,
}

impl Values {
    pub fn enter(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub fn leave(&mut self) {
        self.scopes.pop();
    }

    /// A local comes into scope. It hides an outer one also when it holds no function.
    pub fn bind(&mut self, name: &str, holds: Holds) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_string(), holds);
        }
    }

    pub fn of_local(&self, name: &str) -> Holds {
        self.scopes.iter().rev().find_map(|s| s.get(name)).cloned().unwrap_or_default()
    }

    /// `f = other`, `fs.push(other)`: the local can hold these too.
    pub fn add(&mut self, local: &str, since: usize) {
        let fns = self.since(since);
        if let Some(holds) = self.scopes.iter_mut().rev().find_map(|s| s.get_mut(local)).filter(|_| !fns.is_empty()) {
            holds.fns.extend(fns);
            each_once(&mut holds.fns);
        }
    }

    pub fn name(&mut self, f: FnRef) {
        let places = self.places.entry(f.callee.clone()).or_default();
        let place = places.iter().copied().find(|p| self.fns[*p as usize].res == f.res);
        let place = place.unwrap_or_else(|| {
            let new = self.fns.len() as u32;
            places.push(new);
            self.fns.push(f);
            new
        });
        self.named.push(place);
    }

    /// A local used as a value stands for what it holds.
    pub fn name_local(&mut self, local: &str) {
        if let Some(holds) = self.scopes.iter().rev().find_map(|s| s.get(local)) {
            self.named.extend(&holds.fns);
        }
    }

    pub fn mark(&self) -> usize {
        self.named.len()
    }

    /// The functions named since `mark`.
    pub fn since(&self, mark: usize) -> Vec<u32> {
        let mut fns = self.named[mark..].to_vec();
        each_once(&mut fns);
        fns
    }

    /// `holds` with the functions themselves, for a call.
    pub fn held(&self, holds: Holds) -> Held {
        Held { fns: holds.fns.iter().map(|p| self.fns[*p as usize].clone()).collect(), open: holds.open }
    }
}

fn each_once(places: &mut Vec<u32>) {
    places.sort_unstable();
    places.dedup();
}

/// A `const` or `static` that is used stands for the functions its value names or calls, wherever it is used.
pub fn see_through_consts(defs: &DefTable, calls: &mut [CallResolution], fn_refs: &mut Vec<FnRef>) {
    let is_const = |id: &DefId| matches!(defs.get(*id).kind, DefKind::Const | DefKind::Static);
    let const_of = |r: &Res| match r {
        Res::Def(id) if is_const(id) => Some(*id),
        _ => None,
    };
    let mut own: HashMap<DefId, Vec<FnRef>> = HashMap::new();
    fn_refs.retain(|f| match f.enclosing.filter(|e| is_const(e)) {
        Some(id) => {
            own.entry(id).or_default().push(f.clone());
            false
        }
        None => true,
    });
    for c in calls.iter().filter(|c| !matches!(c.res, Res::Local(_))) {
        if let Some(id) = c.enclosing.filter(|e| is_const(e)) {
            // (the place that uses the `const` is what a finding points at)
            own.entry(id).or_default().push(FnRef { enclosing: None, callee: c.callee.clone(), res: c.res.clone(), location: None });
        }
    }
    let expand = |f: &FnRef| -> Vec<FnRef> {
        let Some(first) = const_of(&f.res) else { return vec![f.clone()] };
        let (mut seen, mut todo, mut out) = (HashSet::from([first]), vec![first], Vec::new());
        while let Some(id) = todo.pop() {
            for g in own.get(&id).into_iter().flatten() {
                match const_of(&g.res) {
                    Some(next) if seen.insert(next) => todo.push(next),
                    Some(_) => {}
                    None => out.push(FnRef { callee: g.callee.clone(), res: g.res.clone(), ..f.clone() }),
                }
            }
        }
        out
    };
    *fn_refs = fn_refs.iter().flat_map(expand).collect();
    for c in calls.iter_mut().filter(|c| c.held.fns.iter().any(|f| const_of(&f.res).is_some())) {
        c.held.fns = c.held.fns.iter().flat_map(expand).collect();
    }
}
