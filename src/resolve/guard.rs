//! The cycle guard of scope lookup and the memo of its cut-free answers (t-908260).
//!
//! Lookup is a recursive search: a name in a module may come from a `use` whose path is itself looked up in the
//! same module, possibly through that module's glob imports. Two things stop it from looping. A lookup already in
//! flight on the current path is cut (it answers nothing), and a lookup in a module whose globs are being resolved
//! sees only the globs resolved so far (`globs.rs`). Both make an answer depend on the path that led to it, and not
//! only by making it smaller: several rules fall back on an empty answer (globs after direct items, the program
//! root for a path's first name, an external glob for a name no module has).
//!
//! The invariant: the memo keeps an answer only when nothing computed for it, at any depth, was cut or read a
//! partial glob list, its own frame's included. Such an answer is the same on every path. Its computation never
//! met a frame in flight, so on another path it could differ only by meeting one there; that frame's own
//! computation would have to contain this lookup and be contained in it. Every other answer is computed afresh
//! each time it is asked for. Resolving with the memo therefore gives exactly the answers resolving without it
//! gives, whatever the order of the lookups (gate: tests/resolve_memo_equivalence_test.rs, memo on against
//! `resolve_program_unmemoized`, with import cycles).
//!
//! Keeping an answer whose cuts only named its own frame (the root of its cycle) is not enough. With
//! `use std::http::*` in a module, a lookup of `std` there is cut inside the glob resolution it starts and falls
//! back on the external glob (`std::http::std`); kept, it then answers the glob's own first name on a later path
//! where a fresh lookup reads the partial glob list and finds nothing. The equivalence gate fails on that rule.
//!
//! The cost: a module whose glob paths start with a bare name (`use m0::*`, not `use crate::m0::*`) reads its
//! partial glob list while resolving them, so its glob targets are not kept and are resolved again for each name
//! looked up through them (cubic in the globs of the module; tests/resolve_glob_scaling_test.rs bounds it).

use super::def::DefId;
use super::lookup::{Found, Ns};
use std::cell::RefCell;
use std::collections::HashMap;

/// One name lookup: the module, the name and its namespace.
pub(super) type LookupKey = (DefId, String, Ns);

/// One computation in flight on the current lookup path.
pub(super) enum Frame {
    /// `lookup_in_module` of the key.
    Lookup(LookupKey),
    /// The glob-import targets of a module (`globs.rs`), with the targets resolved so far: a lookup in the module
    /// while they are being resolved sees those (a read of a partial answer: nothing above it is memoized).
    Globs { module: DefId, targets: Vec<Found> },
}

/// The computations in flight on the current path, and whether a cut happened since the innermost frame started.
#[derive(Default)]
pub(crate) struct Guard {
    pub(super) stack: Vec<Frame>,
    cut: bool,
}

/// What `Guard::enter` hands back to `Guard::leave`.
pub(super) struct Entered {
    depth: usize,
    outer_cut: bool,
}

impl Guard {
    /// Where `key`'s lookup is on the stack, if it is in flight.
    pub(super) fn lookup_at(&self, key: &LookupKey) -> Option<usize> {
        self.stack.iter().position(|f| matches!(f, Frame::Lookup(k) if k == key))
    }

    /// Where `module`'s glob targets are being resolved on the stack, if they are.
    pub(super) fn globs_at(&self, module: DefId) -> Option<usize> {
        self.stack.iter().position(|f| matches!(f, Frame::Globs { module: m, .. } if *m == module))
    }

    /// A lookup was cut, or read the partial answer of a frame in flight: every frame on the stack now has a cut
    /// below it, whichever frame the cut named.
    pub(super) fn cut(&mut self) {
        self.cut = true;
    }

    pub(super) fn enter(&mut self, frame: Frame) -> Entered {
        let depth = self.stack.len();
        self.stack.push(frame);
        Entered { depth, outer_cut: std::mem::take(&mut self.cut) }
    }

    /// Pop the frame `enter` pushed; true when nothing it computed, at any depth, was cut (memoizable).
    pub(super) fn leave(&mut self, entered: Entered) -> (Frame, bool) {
        let frame = self.stack.pop().expect("guard frame entered");
        debug_assert_eq!(self.stack.len(), entered.depth);
        let clean = !self.cut;
        self.cut |= entered.outer_cut;
        (frame, clean)
    }
}

/// Cut-free answers (the module doc), keyed with `explicit_only` at the time of the lookup (it changes answers).
#[derive(Default)]
pub(crate) struct LookupMemo {
    pub(super) found: RefCell<HashMap<(LookupKey, bool), Vec<Found>>>,
    pub(super) globs: RefCell<HashMap<(DefId, bool), Vec<Found>>>,
    /// Lookups and glob resolutions computed (not answered from the memo): the work count the scaling gate reads.
    pub(super) computed: std::cell::Cell<usize>,
    /// Test-only: while set nothing is stored, so every lookup is computed afresh (`test_api.rs`).
    pub(super) off: std::cell::Cell<bool>,
}

impl LookupMemo {
    pub(super) fn count(&self) {
        self.computed.set(self.computed.get() + 1);
    }

    pub(super) fn clear(&mut self) {
        self.found.get_mut().clear();
        self.globs.get_mut().clear();
    }
}
