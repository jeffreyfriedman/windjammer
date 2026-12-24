//! The local names a body has at one place: their types, and whether a name has a value of its own or is a part of
//! another value.

use super::typed_body::Solved;
use super::value_type::ValueType;
use std::collections::BTreeMap;

struct Binding {
    ty: ValueType,
    /// The binding has a value of its own. Not a parameter the function only shares or changes, and not a name a loop,
    /// a match or a closure gives to a part of another value: whether that part moves is a fact of the whole.
    own: bool,
}

pub(super) struct Scopes<'a> {
    solved: &'a Solved,
    open: Vec<BTreeMap<String, Binding>>,
}

impl<'a> Scopes<'a> {
    pub(super) fn new(solved: &'a Solved) -> Scopes<'a> {
        Scopes {
            solved,
            open: vec![BTreeMap::new()],
        }
    }

    pub(super) fn enter(&mut self) {
        self.open.push(BTreeMap::new());
    }

    pub(super) fn leave(&mut self) {
        self.open.pop();
    }

    fn binding(&self, name: &str) -> Option<&Binding> {
        self.open.iter().rev().find_map(|s| s.get(name))
    }

    pub(super) fn get(&self, name: &str) -> Option<&ValueType> {
        self.binding(name).map(|b| &b.ty)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.binding(name).is_some()
    }

    /// Whether `name` holds a value of its own ([`Binding::own`]).
    pub(super) fn owns(&self, name: &str) -> bool {
        self.binding(name).is_some_and(|b| b.own)
    }

    /// The type of `name` where it is read. The solver knows which binding a read of a rebound name is, and its width.
    pub(super) fn read(&self, name: &str, at: Option<(usize, usize)>) -> Option<ValueType> {
        let t = self.get(name)?;
        Some(match at.and_then(|at| self.solved.reads.get(&at)) {
            Some(s) if t.is_number() && s.is_number() => s.clone(),
            Some(s) if t.opaque().is_some() => t.merge(s).unwrap_or_else(|| t.clone()),
            _ => t.clone(),
        })
    }

    pub(super) fn define(&mut self, name: &str, ty: ValueType, own: bool) {
        // A width that only a later use decides, or an element type only a later `push` does, comes from the solver.
        let ty = match self.solved.locals.get(name) {
            Some(s) if ty.opaque().is_some() => ty.merge(s).unwrap_or(ty),
            _ => ty,
        };
        self.open
            .last_mut()
            .expect("a scope is open")
            .insert(name.to_string(), Binding { ty, own });
    }
}
