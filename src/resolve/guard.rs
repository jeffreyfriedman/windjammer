//! The cycle guard of scope lookup and the memo of its path-independent answers (t-908260).
//!
//! Lookup is a recursive search: a name in a module may come from a `use` whose path is itself looked up in the
//! same module, possibly through that module's glob imports. A lookup already in flight on the current path is
//! cut (it answers nothing), so an answer can depend on the path that led to it. The guard records how far down the
//! path a cut reached; a finished lookup whose cuts only named itself, or lookups it started, gives the same answer
//! on every path, and the memo keeps it. Everything else is recomputed, so the memo never changes an answer.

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
    /// while they are being resolved sees those (and is path-dependent, so it is not memoized).
    Globs { module: DefId, targets: Vec<Found> },
}

/// The computations in flight on the current path, and the lowest stack index a cut has named since the innermost
/// frame started (`None`: no cut below it).
#[derive(Default)]
pub(crate) struct Guard {
    pub(super) stack: Vec<Frame>,
    low: Option<usize>,
}

/// What `Guard::enter` hands back to `Guard::leave`.
pub(super) struct Entered {
    depth: usize,
    outer_low: Option<usize>,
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

    /// A cut (or a read of a partial answer) named the frame at `at`.
    pub(super) fn cut(&mut self, at: usize) {
        self.low = Some(self.low.map_or(at, |l| l.min(at)));
    }

    pub(super) fn enter(&mut self, frame: Frame) -> Entered {
        let depth = self.stack.len();
        self.stack.push(frame);
        Entered { depth, outer_low: self.low.take() }
    }

    /// Pop the frame `enter` pushed; true when its answer does not depend on the path below it (memoizable).
    pub(super) fn leave(&mut self, entered: Entered) -> (Frame, bool) {
        let frame = self.stack.pop().expect("guard frame entered");
        debug_assert_eq!(self.stack.len(), entered.depth);
        // a cut that named this frame or one above it is the same on every path
        let low = self.low.filter(|l| *l < entered.depth);
        self.low = match (entered.outer_low, low) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        (frame, low.is_none())
    }
}

/// Path-independent answers, keyed with `explicit_only` at the time of the lookup (it changes answers).
#[derive(Default)]
pub(crate) struct LookupMemo {
    pub(super) found: RefCell<HashMap<(LookupKey, bool), Vec<Found>>>,
    pub(super) globs: RefCell<HashMap<(DefId, bool), Vec<Found>>>,
    /// Lookups and glob resolutions computed (not answered from the memo): the work count the scaling gate reads.
    pub(super) computed: std::cell::Cell<usize>,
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
