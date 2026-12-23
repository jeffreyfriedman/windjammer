//! The targets of a module's glob imports (`use model::*`), resolved together (t-908260).
//!
//! A glob's path starts with a name looked up in the module itself, and that lookup may find the name through the
//! module's other globs (`use adapters::*; use http::*` with `http` a child of `adapters`). Resolving each glob
//! afresh inside every lookup re-resolved the other globs once per route through them: factorial in the number of
//! globs of a module, about 800 s of `wj test` on an 11-file tool. Here the globs of a module are resolved together
//! as a fixpoint, each at most once per round (and the targets are kept when no lookup for them was cut or read
//! the partial list, `guard.rs`):
//!
//! 1. Every glob whose first name the module's own scope answers (its items, named imports, the globs resolved so
//!    far, its public children) is resolved; repeat while that resolves one more.
//! 2. When none does, the first remaining glob (in source order) whose first name the program root answers is
//!    resolved through the root (a sibling file), and step 1 runs again: what it brings in is in scope for the rest.
//! 3. A glob neither answers names something outside the program (`std::..`, a crate): `Found::External`.
//!
//! The module's scope therefore wins over the root for a first name, as in a single lookup, and the answer does not
//! depend on the name being looked up (only, as any lookup does, on a lookup of a first name already in flight,
//! which is cut). Order: the targets come back in the globs' source order.

use super::collect::Collected;
use super::def::DefId;
use super::guard::{Frame, Guard};
use super::lookup::{Found, Ns};
use super::uses::Binding;

impl Collected<'_> {
    /// The resolved targets of `module`'s glob imports, in source order (see the module doc).
    pub(super) fn glob_targets(&self, module: DefId, guard: &mut Guard) -> Vec<Found> {
        let globs: Vec<&[String]> = self.modules[&module]
            .uses
            .iter()
            .filter(|u| u.binding == Binding::Glob)
            .map(|u| u.segments.as_slice())
            .collect();
        if globs.is_empty() {
            return Vec::new();
        }
        // in flight before the memo, as in `lookup_in_module`: what a path sees never depends on what is stored
        if let Some(at) = guard.globs_at(module) {
            // a lookup in the module while its globs resolve: it sees the ones resolved so far
            guard.cut();
            let Frame::Globs { targets, .. } = &guard.stack[at] else {
                unreachable!("globs_at names a Globs frame")
            };
            return targets.clone();
        }
        let memo_key = (module, self.explicit_only.get());
        if let Some(t) = self.lookup_memo.globs.borrow().get(&memo_key) {
            return t.clone();
        }
        self.lookup_memo.count();
        let entered = guard.enter(Frame::Globs { module, targets: Vec::new() });
        let depth = guard.stack.len() - 1;
        let mut resolved: Vec<Option<Vec<Found>>> = vec![None; globs.len()];
        loop {
            let mut progressed = false;
            for (i, segs) in globs.iter().enumerate() {
                if resolved[i].is_some() {
                    continue;
                }
                let first = self.lookup_in_module(module, &segs[0], Ns::Type, guard);
                if !first.is_empty() {
                    resolved[i] = Some(self.resolve_rest(first, segs, Ns::Type, guard));
                    publish(guard, depth, &resolved);
                    progressed = true;
                }
            }
            if progressed {
                continue;
            }
            if module == self.root {
                break;
            }
            let through_root = globs.iter().enumerate().find_map(|(i, segs)| {
                if resolved[i].is_some() {
                    return None;
                }
                let first = self.lookup_in_module(self.root, &segs[0], Ns::Type, guard);
                (!first.is_empty()).then_some((i, first))
            });
            let Some((i, first)) = through_root else { break };
            resolved[i] = Some(self.resolve_rest(first, globs[i], Ns::Type, guard));
            publish(guard, depth, &resolved);
        }
        let (_, clean) = guard.leave(entered);
        let targets: Vec<Found> = globs
            .iter()
            .zip(resolved)
            .flat_map(|(segs, r)| r.unwrap_or_else(|| vec![Found::External(segs.to_vec())]))
            .collect();
        if clean && !self.lookup_memo.off.get() {
            self.lookup_memo.globs.borrow_mut().insert(memo_key, targets.clone());
        }
        targets
    }
}

/// Make the globs resolved so far visible to lookups in the module (its frame at `depth`).
fn publish(guard: &mut Guard, depth: usize, resolved: &[Option<Vec<Found>>]) {
    if let Frame::Globs { targets, .. } = &mut guard.stack[depth] {
        *targets = resolved.iter().flatten().flatten().cloned().collect();
    }
}
