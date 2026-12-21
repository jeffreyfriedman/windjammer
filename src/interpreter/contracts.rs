//! `@requires` / `@ensures` (design by contract), checked by the interpreter exactly as compiled code does.
//!
//! `@requires` runs after the arguments are bound. `@ensures` reads the parameters as they were at entry
//! (a snapshot taken before the body) and `result`, the value of the body. `self` is never snapshotted: in
//! `@ensures` it is the exit state, in both engines. The check sits where the body's
//! outcome is known (after `return` and `?` are resolved), so every exit path is checked once.

use super::engine::{FuncDef, Interpreter};
use super::error::{panic_ctl, R};
use super::place::deref_value;
use super::value::Value;
use crate::parser::DecoratorKind;

impl Interpreter {
    pub(crate) fn has_contracts(f: &FuncDef) -> bool {
        f.decorators.iter().any(|d| d.is(DecoratorKind::Requires) || d.is(DecoratorKind::Ensures))
    }

    /// Run the `@requires` conditions in the callee's scope (parameters bound).
    pub(crate) fn check_requires(&mut self, f: &FuncDef) -> R<()> {
        for d in f.decorators.iter().filter(|d| d.is(DecoratorKind::Requires)) {
            if let Some((_, cond)) = d.arguments.first() {
                if !self.contract_holds(cond)? {
                    return Err(panic_ctl(format!("Precondition violation (@requires) in `{}`", f.name)));
                }
            }
        }
        Ok(())
    }

    /// The parameters' values at entry, for `@ensures` (empty when the function has no `@ensures`).
    pub(crate) fn snapshot_for_ensures(&self, f: &FuncDef) -> Vec<(&'static str, Value)> {
        if !f.decorators.iter().any(|d| d.is(DecoratorKind::Ensures)) {
            return Vec::new();
        }
        f.params
            .iter()
            .filter(|p| p.name != "self")
            .filter_map(|p| {
                let slot = self.lookup_var(p.name.as_str())?;
                let v = slot.borrow().clone();
                Some((p.name.as_str(), deref_value(v).ok()?))
            })
            .collect()
    }

    /// Run the `@ensures` conditions with `result` and the entry snapshots in scope.
    pub(crate) fn check_ensures(&mut self, f: &FuncDef, snaps: Vec<(&'static str, Value)>, result: &Value) -> R<()> {
        let mark = self.scope.vars.len();
        for (name, v) in snaps {
            self.define(name, v);
        }
        self.define("result", result.clone());
        let mut outcome = Ok(());
        for d in f.decorators.iter().filter(|d| d.is(DecoratorKind::Ensures)) {
            if let Some((_, cond)) = d.arguments.first() {
                match self.contract_holds(cond) {
                    Ok(true) => {}
                    Ok(false) => {
                        outcome = Err(panic_ctl(format!("Postcondition violation (@ensures) in `{}`", f.name)));
                        break;
                    }
                    Err(e) => {
                        outcome = Err(e);
                        break;
                    }
                }
            }
        }
        self.scope.vars.truncate(mark);
        outcome
    }

    fn contract_holds(&mut self, cond: &'static crate::parser::Expression<'static>) -> R<bool> {
        match deref_value(self.eval(cond)?)? {
            Value::Bool(b) => Ok(b),
            other => Err(panic_ctl(format!("a contract condition must be a bool, found {}", other.type_name()))),
        }
    }
}
