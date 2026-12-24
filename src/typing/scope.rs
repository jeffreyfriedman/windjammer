//! The local names a body has at one place: their types, what a later use still has to say about them, and whether a
//! name has a value of its own or is a part of another value.

use super::typed_body::Solved;
use super::value_type::ValueType;
use std::collections::BTreeMap;

#[derive(Clone)]
struct Binding {
    ty: ValueType,
    /// For a `let` whose type its value did not fix, the node of that value.
    open: Option<usize>,
    /// The binding has a value of its own. Not a parameter the function only shares or changes, and not a name a loop,
    /// a match or a closure gives to a part of another value: whether that part moves is a fact of the whole.
    own: bool,
}

pub(super) struct Scopes<'a> {
    solved: &'a Solved,
    open: Vec<BTreeMap<String, Binding>>,
    /// What a later use fixed in a `let` whose value did not say it (`let mut log = []`, then `log.push(n)`), by the
    /// value's node: the next pass starts from it.
    refined: BTreeMap<usize, ValueType>,
}

impl<'a> Scopes<'a> {
    pub(super) fn new(solved: &'a Solved) -> Scopes<'a> {
        Scopes {
            solved,
            open: vec![BTreeMap::new()],
            refined: BTreeMap::new(),
        }
    }

    /// Start the body again, knowing what the uses of the pass before fixed.
    pub(super) fn restart(&mut self) {
        self.open = vec![BTreeMap::new()];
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

    /// Whether only the number default gave `name` its type.
    pub(super) fn is_default(&self, name: &str) -> bool {
        self.binding(name)
            .is_some_and(|b| b.open.is_some() && b.ty.is_number())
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
        self.open.last_mut().expect("a scope is open").insert(
            name.to_string(),
            Binding {
                ty,
                open: None,
                own,
            },
        );
    }

    /// The value at `node` did not fix the type of `name`: a later use may.
    pub(super) fn leave_open(&mut self, name: &str, node: usize) {
        if let Some(b) = self.open.last_mut().and_then(|s| s.get_mut(name)) {
            b.open = Some(node);
        }
    }

    /// A use of the local `name` needs type `ty`, and the local's own value did not fix its type: the next pass does.
    pub(super) fn refine(&mut self, name: &str, ty: &ValueType) {
        let Some(Binding {
            ty: now,
            open: Some(node),
            ..
        }) = self.binding(name).cloned()
        else {
            return;
        };
        let same_kind = matches!(
            (&now, ty),
            (ValueType::Int { .. }, ValueType::Int { .. })
                | (ValueType::Float { .. }, ValueType::Float { .. })
        );
        let better = if now.is_number() {
            same_kind && *ty != now
        } else {
            ty.opaque().is_none() && now.merge(ty).is_some()
        };
        if better {
            self.refined.entry(node).or_insert_with(|| ty.clone());
        }
    }

    /// What a use fixed for the value at `node` in the pass before.
    pub(super) fn refined(&self, node: usize) -> Option<&ValueType> {
        self.refined.get(&node)
    }

    pub(super) fn refinements(&self) -> usize {
        self.refined.len()
    }
}
