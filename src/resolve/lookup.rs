//! Scope lookup: items, imports (explicit, aliased, glob, re-exported) and `crate`/`self`/`super`.
//!
//! Lookup is lazy; it never consults methods (those live in impls). Lookups that read each other in a cycle are
//! answered together, as one strongly connected component (`Collected::visit`,
//! docs/design/resolve-lookup-memo.md).

use super::collect::{base_type_name, Collected};
use super::def::{Def, DefId, DefKind};
use super::uses::Binding;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ns {
    Type,
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Def(DefId),
    /// Resolves outside the program; full path attached.
    External(Vec<String>),
}

/// The keys being answered, oldest first: the solver's stack (`Collected::visit`). A lookup from outside starts an
/// empty one.
type Guard = Vec<Open>;

/// A lookup answer per name, keyed by (module, namespace, `explicit_only`): a hit borrows the name and allocates nothing.
type ByName<T> = HashMap<String, HashMap<(DefId, Ns, bool), T>>;

/// What an open key waits on after an evaluation: a rule for "nothing found" that was not applied, because a key it
/// read is not final (`LookupMemo::empty_is_certain`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wait {
    No,
    /// Only "no glob finds the name": if the key is still empty when its component settles, its fallback applies (with
    /// this external glob path). That needs no evaluation.
    Fallback(Option<Vec<String>>),
    /// Any other rule (a named import or a path segment found nothing, through the key's own component). It is
    /// never applied: whether the import finds nothing would depend on what the rule itself then answers. The import
    /// stays unresolved, and nothing it would shadow is taken in its place.
    Held,
}

/// One read of an open key: its stack position, whether a glob read it (the reader's answer then includes the key's
/// whole answer), and how many answers of the key the reader has taken into account (answers only grow, so the count
/// is a version).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Read {
    node: usize,
    glob: bool,
    len: usize,
}

/// A key (module, name, namespace) whose answer is not final: one entry of the solver's stack. As in Tarjan's
/// algorithm, a key stays on the stack until its strongly connected component is answered.
pub(crate) struct Open {
    module: DefId,
    name: String,
    ns: Ns,
    /// The lowest stack position this key is known to reach (Tarjan's low link).
    low: usize,
    /// The answer so far. It only grows.
    value: Vec<Found>,
    /// What the latest strict evaluation waits on.
    wait: Wait,
    /// The open keys it reads, sorted by (position, glob).
    reads: Vec<Read>,
    /// The open keys that read it, as (position, glob).
    readers: Vec<(usize, bool)>,
    /// Its answer grew and its readers have not been told.
    grew: bool,
    /// A key it read by name grew: it is evaluated again.
    dirty: bool,
    /// Its fallback has been applied (`Wait::Fallback`).
    fell_back: bool,
}

/// What one evaluation of a key has seen so far (`Collected::evaluate`).
#[derive(Default)]
struct Scope {
    /// The open keys read.
    reads: Vec<Read>,
    /// An open key was read since the innermost `LookupMemo::window` opened: an empty result may still grow.
    unsettled: bool,
    /// A rule for "nothing found" was held back (`LookupMemo::empty_is_certain`).
    held: bool,
    /// The lookups being made find the front of a longer path (`LookupMemo::path_front`).
    front: bool,
}

/// The result of one evaluation of a key.
struct Eval {
    out: Vec<Found>,
    reads: Vec<Read>,
    wait: Wait,
}

/// The memo of `lookup_in_module` and the state of its solver (docs/design/resolve-lookup-memo.md). Lookups are
/// solved per strongly connected component of the keys that read each other, so every answer is final when it is
/// filed and is the same whichever key of its component was asked first.
#[derive(Default)]
pub(crate) struct LookupMemo {
    /// Final answers, filed a whole component at a time.
    done: RefCell<ByName<Vec<Found>>>,
    /// The stack position of each open key, by name, then (module, namespace).
    open: RefCell<HashMap<String, HashMap<(DefId, Ns), usize>>>,
    /// The keys left unresolved because a named import or a path of theirs finds nothing only through the key's own
    /// component, by name, then (module, namespace): the modules of a shortest cycle of reads through the key, from
    /// its module back to it (`Collected::import_cycle`).
    cyclic: RefCell<HashMap<String, HashMap<(DefId, Ns), Vec<DefId>>>>,
    /// Stack positions of the open keys with `grew` or `dirty` set, in the order they were set.
    work: RefCell<Vec<usize>>,
    /// The evaluation in progress.
    scope: RefCell<Scope>,
    /// Evaluations of a key: every lookup not answered from the memo, and every repeat while its component is
    /// solved. The work the bound tests pin.
    pub(crate) computed: Cell<u64>,
}

impl LookupMemo {
    pub(crate) fn clear(&self) {
        self.done.borrow_mut().clear();
        self.cyclic.borrow_mut().clear();
        self.open.borrow_mut().clear();
        self.work.borrow_mut().clear();
    }

    fn done(&self, module: DefId, name: &str, ns: Ns, explicit_only: bool) -> Option<Vec<Found>> {
        self.done
            .borrow()
            .get(name)
            .and_then(|by_key| by_key.get(&(module, ns, explicit_only)))
            .cloned()
    }

    /// The stack position of the key when it is open.
    fn open_at(&self, module: DefId, name: &str, ns: Ns, guard: &Guard) -> Option<usize> {
        let at = *self.open.borrow().get(name)?.get(&(module, ns))?;
        let node = guard.get(at)?;
        (node.module == module && node.ns == ns && node.name == name).then_some(at)
    }

    fn set_open(&self, module: DefId, name: &str, ns: Ns, at: usize) {
        let mut open = self.open.borrow_mut();
        match open.get_mut(name) {
            Some(by_key) => {
                by_key.insert((module, ns), at);
            }
            None => {
                open.insert(name.to_string(), HashMap::from([((module, ns), at)]));
            }
        }
    }

    /// File the final answer of a key and take it off the open index.
    fn file(&self, key: (DefId, &str, Ns), explicit_only: bool, answer: Vec<Found>) {
        let (module, name, ns) = key;
        let mut open = self.open.borrow_mut();
        let emptied = open.get_mut(name).is_some_and(|by_key| {
            by_key.remove(&(module, ns));
            by_key.is_empty()
        });
        if emptied {
            open.remove(name);
        }
        let mut done = self.done.borrow_mut();
        match done.get_mut(name) {
            Some(by_key) => {
                by_key.insert((module, ns, explicit_only), answer);
            }
            None => {
                let by_key = HashMap::from([((module, ns, explicit_only), answer)]);
                done.insert(name.to_string(), by_key);
            }
        }
    }

    /// The evaluation in progress read the open key at `node`, which had `len` answers.
    fn note_read(&self, node: usize, glob: bool, len: usize) {
        let mut scope = self.scope.borrow_mut();
        scope.reads.push(Read { node, glob, len });
        scope.unsettled = true;
    }

    /// Say whether the lookups that follow find the front of a longer path: what they answer is not an answer of the
    /// key being evaluated, but gets more segments (`a` in `use a::b`, or the target of `use a::*`). Returns the
    /// state to restore.
    ///
    /// For the front of a path, an open key answers with its program definitions only (`Collected::read_key`). An
    /// outside path with more segments is a longer outside path, so a component that fed its own outside answers
    /// back as path fronts would never stop growing (`use a::a` would answer `a::a`, `a::a::a`, ...). The front then
    /// reads as not found, as it did when the walk cut every cycle. An outside answer that is read whole (the `g` of
    /// `use a::g`) passes through unchanged, so the answers a component can hold are a fixed, finite set.
    fn path_front(&self, on: bool) -> bool {
        std::mem::replace(&mut self.scope.borrow_mut().front, on)
    }

    fn at_path_front(&self) -> bool {
        self.scope.borrow().front
    }

    /// Open a window: `Scope::unsettled` then tells whether the lookups made since read an open key. Returns the
    /// enclosing window's state, for `close_window`.
    fn window(&self) -> bool {
        std::mem::replace(&mut self.scope.borrow_mut().unsettled, false)
    }

    /// Close a window: what it read, the enclosing window read too.
    fn close_window(&self, outer: bool) {
        self.scope.borrow_mut().unsettled |= outer;
    }

    /// The result of the current window is empty: may the rule for "nothing found" be applied? Only when the window
    /// read no open key: then the result is final. Otherwise the rule is held back: the caller answers nothing, and
    /// the key waits (`Wait::Held`). So no rule is ever applied to an "empty" that can still fill.
    fn empty_is_certain(&self) -> bool {
        let mut scope = self.scope.borrow_mut();
        if !scope.unsettled {
            return true;
        }
        scope.held = true;
        false
    }

    /// Like `empty_is_certain`, for "no glob finds the name": holding it back is not recorded, because the key's
    /// fallback is applied when its component has settled, without evaluating it again (`Wait::Fallback`).
    fn no_glob_is_certain(&self) -> bool {
        !self.scope.borrow().unsettled
    }
}

/// Add to `value` the answers of `more` it does not have. True when it grew.
fn merge(value: &mut Vec<Found>, more: Vec<Found>) -> bool {
    let before = value.len();
    for f in more {
        if !value.contains(&f) {
            value.push(f);
        }
    }
    value.len() > before
}

/// The order answers of a cyclic component are filed in: definitions by id, then outside paths. It makes the filed
/// answer independent of the order the component was walked in.
fn canonical(value: &mut [Found]) {
    value.sort_by(|a, b| match (a, b) {
        (Found::Def(x), Found::Def(y)) => x.cmp(y),
        (Found::Def(_), Found::External(_)) => std::cmp::Ordering::Less,
        (Found::External(_), Found::Def(_)) => std::cmp::Ordering::Greater,
        (Found::External(x), Found::External(y)) => x.cmp(y),
    });
}

const MAX_ALIAS_DEPTH: u8 = 8;

/// The crate roots of the extern prelude: in scope everywhere, and members of no external module.
pub(super) const EXTERN_ROOTS: &[&str] = &["std", "core", "alloc"];

pub(super) fn accepts(def: &Def, ns: Ns) -> bool {
    match ns {
        Ns::Type => def.in_type_ns(),
        Ns::Value => def.in_value_ns(),
    }
}

fn dedupe(v: Vec<Found>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::with_capacity(v.len());
    for f in v {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

impl<'a> Collected<'a> {
    /// Look `name` up in `module`'s scope (items, imports, globs).
    pub fn lookup(&self, module: DefId, name: &str, ns: Ns) -> Vec<Found> {
        self.lookup_in_module(module, name, ns, &mut Vec::new())
    }

    /// Resolve a (possibly qualified) type path as written in `module`.
    pub fn resolve_type_path(&self, module: DefId, segs: &[String]) -> Vec<Found> {
        self.resolve_use_path(module, segs, Ns::Type, &mut Vec::new())
    }

    pub fn parent_of(&self, module: DefId) -> Option<DefId> {
        self.modules.get(&module).and_then(|m| m.parent)
    }

    pub(super) fn lookup_in_module(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
        self.read_key(module, name, ns, guard, false)
    }

    /// The answer for a key: from the memo when it is final, else as far as it is known. A key not seen yet is
    /// answered first (`visit`). When the answer is not final (the key is open: it is in a component still being
    /// solved), the evaluation in progress is recorded as its reader, through a glob import (`glob`) or by name.
    ///
    /// For the front of a longer path, an open key answers with its program definitions only
    /// (`LookupMemo::path_front`).
    fn read_key(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
        glob: bool,
    ) -> Vec<Found> {
        if let Some(special) = self.special_segment(module, name) {
            return if ns == Ns::Type { special } else { Vec::new() };
        }
        let memo = &self.lookup_memo;
        let explicit_only = self.explicit_only.get();
        if let Some(done) = memo.done(module, name, ns, explicit_only) {
            return done;
        }
        let at = match memo.open_at(module, name, ns, guard) {
            Some(at) => at,
            None => {
                let at = self.visit(module, name, ns, guard);
                if at >= guard.len() {
                    return memo
                        .done(module, name, ns, explicit_only)
                        .unwrap_or_default();
                }
                at
            }
        };
        let mut value = guard[at].value.clone();
        if !glob && memo.at_path_front() {
            value.retain(|f| matches!(f, Found::Def(_)));
        }
        memo.note_read(at, glob, guard[at].value.len());
        value
    }

    /// Answer a key not seen yet: one step of Tarjan's algorithm over the keys that read each other (a key reads the
    /// keys its named imports, its path segments and its glob imports look up). The key goes on the stack and is
    /// evaluated, which visits the keys it reads first. A key that read no open key is final at once. Otherwise it
    /// stays open, and when it is the root of its strongly connected component, the whole component is solved and
    /// filed (`solve`). Returns its stack position: it is still open when the stack is longer than that.
    fn visit(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> usize {
        let memo = &self.lookup_memo;
        let at = guard.len();
        let base = memo.work.borrow().len();
        guard.push(Open {
            module,
            name: name.to_string(),
            ns,
            low: at,
            value: Vec::new(),
            wait: Wait::No,
            reads: Vec::new(),
            readers: Vec::new(),
            grew: false,
            dirty: false,
            fell_back: false,
        });
        memo.set_open(module, name, ns, at);
        let ev = self.evaluate(at, guard);
        if ev.reads.is_empty() {
            // It read only final answers: it is a component of its own, and what it found is final. Its answer keeps
            // the order of its `use` lines.
            guard.truncate(at);
            memo.file((module, name, ns), self.explicit_only.get(), ev.out);
            return at;
        }
        self.absorb(at, ev, guard);
        if guard[at].low == at {
            self.solve(at, base, guard);
        }
        at
    }

    /// Evaluate the open key at `at` once, against the answers as they stand.
    fn evaluate(&self, at: usize, guard: &mut Guard) -> Eval {
        let memo = &self.lookup_memo;
        memo.computed.set(memo.computed.get() + 1);
        let (module, name, ns) = (guard[at].module, guard[at].name.clone(), guard[at].ns);
        let outer = memo.scope.replace(Scope::default());
        let (out, no_glob) = self.answer_key(module, &name, ns, guard);
        let scope = memo.scope.replace(outer);
        let wait = match no_glob {
            _ if scope.held => Wait::Held,
            Some(external) => Wait::Fallback(external),
            None => Wait::No,
        };
        Eval {
            out,
            reads: scope.reads,
            wait,
        }
    }

    /// What `name` means in `module`, from the answers as they stand: its items and named imports, which shadow its
    /// globs; else what its globs find; else its fallback (`glob_fallback`). Each "else" is a rule for "nothing
    /// found": it applies only when that is certain (`LookupMemo::empty_is_certain`), and otherwise the key answers
    /// nothing for now. The second value is set when only "no glob finds the name" was held back: the external glob
    /// path for the fallback.
    #[allow(clippy::type_complexity)]
    fn answer_key(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> (Vec<Found>, Option<Option<Vec<String>>>) {
        let memo = &self.lookup_memo;
        let outer = memo.window();
        let direct = self.lookup_direct(module, name, ns, guard);
        let certain = !direct.is_empty() || memo.empty_is_certain();
        memo.close_window(outer);
        if !direct.is_empty() {
            return (dedupe(direct), None);
        }
        if !certain {
            return (Vec::new(), None);
        }
        let outer = memo.window();
        let (found, external) = self.glob_answers(module, name, ns, guard);
        let certain = !found.is_empty() || memo.no_glob_is_certain();
        memo.close_window(outer);
        if !found.is_empty() {
            return (dedupe(found), None);
        }
        if !certain {
            return (Vec::new(), Some(external));
        }
        (self.glob_fallback(module, external, name, ns, guard), None)
    }

    /// Take the result of an evaluation of the open key at `at`: its answers, the keys it read (as edges, so their
    /// later answers reach it) and its low link.
    fn absorb(&self, at: usize, ev: Eval, guard: &mut Guard) {
        let Eval {
            out,
            mut reads,
            wait,
        } = ev;
        let mut grew = merge(&mut guard[at].value, out);
        let mut dirty = false;
        let mut low = guard[at].low;
        // one read per (key, glob), with the fewest answers it saw
        reads.sort_unstable();
        reads.dedup_by_key(|r| (r.node, r.glob));
        for r in reads {
            low = low.min(guard[r.node].low);
            if r.glob && r.node == at {
                continue;
            }
            let known = guard[at]
                .reads
                .binary_search_by_key(&(r.node, r.glob), |e| (e.node, e.glob));
            let i = match known {
                Ok(i) => {
                    let seen = &mut guard[at].reads[i].len;
                    *seen = (*seen).max(r.len);
                    i
                }
                Err(i) => {
                    guard[at].reads.insert(i, r);
                    guard[r.node].readers.push((at, r.glob));
                    i
                }
            };
            // the key has grown since it was read
            let now = guard[r.node].value.len();
            if now > guard[at].reads[i].len {
                guard[at].reads[i].len = now;
                if r.glob {
                    let more = guard[r.node].value.clone();
                    grew |= merge(&mut guard[at].value, more);
                } else {
                    dirty = true;
                }
            }
        }
        let node = &mut guard[at];
        node.low = low;
        node.wait = wait;
        self.mark(at, guard, grew, dirty);
    }

    /// Queue the open key at `at`: its answer grew, or a key it read by name did.
    fn mark(&self, at: usize, guard: &mut Guard, grew: bool, dirty: bool) {
        if !grew && !dirty {
            return;
        }
        let node = &mut guard[at];
        if !node.grew && !node.dirty {
            self.lookup_memo.work.borrow_mut().push(at);
        }
        node.grew |= grew;
        node.dirty |= dirty;
    }

    /// Bring the open keys from `root` up to their least fixed point: until no answer grows. A grown answer goes to
    /// its glob readers as it is (a glob reader's answer includes it, so nothing is evaluated: a ring of globs costs
    /// one evaluation per module), and a reader by name is evaluated again. An evaluation only adds answers when
    /// answers are added (no rule for "nothing found" is applied to a result that can grow), so the fixed point does
    /// not depend on the order of the work. `base` is the length of the work list when `root` was visited: everything
    /// above it belongs to keys from `root` up.
    fn settle(&self, root: usize, base: usize, guard: &mut Guard) {
        let memo = &self.lookup_memo;
        loop {
            let next = {
                let mut work = memo.work.borrow_mut();
                if work.len() > base {
                    work.pop()
                } else {
                    None
                }
            };
            let Some(x) = next else {
                return;
            };
            if guard[x].grew {
                guard[x].grew = false;
                let value = guard[x].value.clone();
                for (r, glob) in guard[x].readers.clone() {
                    let Ok(i) = guard[r]
                        .reads
                        .binary_search_by_key(&(x, glob), |e| (e.node, e.glob))
                    else {
                        continue;
                    };
                    if guard[r].reads[i].len >= value.len() {
                        continue;
                    }
                    guard[r].reads[i].len = value.len();
                    if glob {
                        let grew = merge(&mut guard[r].value, value.clone());
                        self.mark(r, guard, grew, false);
                    } else {
                        self.mark(r, guard, false, true);
                    }
                }
            }
            if guard[x].dirty {
                guard[x].dirty = false;
                let ev = self.evaluate(x, guard);
                self.absorb(x, ev, guard);
                // an evaluation can reach a key open below the root: then the root is no root (`solve`)
                if guard[x].low < guard[root].low {
                    guard[root].low = guard[x].low;
                }
            }
        }
    }

    /// Answer the strongly connected component rooted at stack position `root`: every open key from there up. The
    /// answer is a property of the component, not of the key the lookup entered it by.
    ///
    /// 1. Settle: the least fixed point of the evaluations (`settle`). It is unique, because no evaluation applies a
    ///    rule for "nothing found" to a result that read an open key.
    /// 2. Fall back: a key that is empty at the fixed point and waits only on "no glob finds the name" can get
    ///    nothing more from the program: every source it has is in the fixed point. Its fallback applies. All such
    ///    keys of the component get their fallback at once, from that one fixed point (none is evaluated, so none
    ///    sees another's), and the fallback answers then travel like any answer: the two steps repeat.
    ///
    /// A key that waits on any other rule (`Wait::Held`) keeps what it has: a named import that finds nothing only
    /// through its own component is unresolved.
    ///
    /// Settling after a fallback can reach a key not seen before that reads back into the component (it joins, above
    /// the root), or a key open below `root` (then this was no whole component: it is left open for the root below).
    /// Either way the fallbacks already applied stand. They were applied to a set of keys that read nothing outside
    /// itself before them, so they are the same whichever key the lookup entered by; only what they answer made the
    /// component larger, and the larger component goes on from the same answers.
    fn solve(&self, root: usize, base: usize, guard: &mut Guard) {
        let memo = &self.lookup_memo;
        loop {
            self.settle(root, base, guard);
            if guard[root].low < root {
                return;
            }
            let mut fallbacks: Vec<(usize, Vec<Found>)> = Vec::new();
            for at in root..guard.len() {
                let node = &guard[at];
                let Wait::Fallback(external) = &node.wait else {
                    continue;
                };
                if !node.value.is_empty() || node.fell_back {
                    continue;
                }
                let (module, name, ns, external) =
                    (node.module, node.name.clone(), node.ns, external.clone());
                let out = self.glob_fallback(module, external, &name, ns, guard);
                fallbacks.push((at, out));
            }
            if fallbacks.is_empty() {
                break;
            }
            for (at, out) in fallbacks {
                guard[at].fell_back = true;
                let grew = merge(&mut guard[at].value, out);
                self.mark(at, guard, grew, false);
            }
        }
        let explicit_only = self.explicit_only.get();
        memo.work.borrow_mut().truncate(base);
        for at in root..guard.len() {
            if guard[at].wait != Wait::Held || !guard[at].value.is_empty() {
                continue;
            }
            let cycle = self.cycle_through(at, root, guard);
            let node = &guard[at];
            memo.cyclic
                .borrow_mut()
                .entry(node.name.clone())
                .or_default()
                .insert((node.module, node.ns), cycle);
        }
        for mut node in guard.split_off(root) {
            canonical(&mut node.value);
            memo.file(
                (node.module, &node.name, node.ns),
                explicit_only,
                node.value,
            );
        }
    }

    /// The modules of a shortest cycle of reads from the open key at `at` back to it, within its component (the keys
    /// from `root` up): its own module first and last. The reads of a key are followed in the order of (module,
    /// name, namespace), so the cycle named does not depend on the order the component was walked in.
    fn cycle_through(&self, at: usize, root: usize, guard: &Guard) -> Vec<DefId> {
        let order = |n: usize| {
            (
                guard[n].module,
                guard[n].name.as_str(),
                guard[n].ns == Ns::Value,
            )
        };
        // breadth first: `from[n - root]` is the key the search reached `n` from
        let mut from: Vec<Option<usize>> = vec![None; guard.len() - root];
        let mut queue = std::collections::VecDeque::from([at]);
        let mut last = None;
        'search: while let Some(x) = queue.pop_front() {
            let mut next: Vec<usize> = guard[x]
                .reads
                .iter()
                .map(|r| r.node)
                .filter(|n| *n >= root)
                .collect();
            next.sort_by(|a, b| order(*a).cmp(&order(*b)));
            next.dedup();
            for n in next {
                if n == at {
                    last = Some(x);
                    break 'search;
                }
                if from[n - root].is_none() {
                    from[n - root] = Some(x);
                    queue.push_back(n);
                }
            }
        }
        let mut modules = vec![guard[at].module];
        let mut x = last;
        while let Some(n) = x {
            if n == at {
                break;
            }
            modules.push(guard[n].module);
            x = from[n - root];
        }
        modules.push(guard[at].module);
        modules.reverse();
        // a step between two names of one module is no step between modules
        let (first, last) = (0, modules.len() - 1);
        let mut out = Vec::with_capacity(modules.len());
        for (i, m) in modules.into_iter().enumerate() {
            if i == first || i == last || out.last() != Some(&m) {
                out.push(m);
            }
        }
        if out.len() > 2 && out[out.len() - 2] == out[out.len() - 1] {
            out.remove(out.len() - 2);
        }
        out
    }

    /// The cycle a named import of `name` in `module` resolves only through: the modules from `module` back to it
    /// (`c`, `h`, `c` when c imports the name from h and h has it only through its glob of c). None when the name
    /// has an answer, or finds nothing for another reason. It reads what the lookups made so far have filed.
    pub(crate) fn import_cycle(&self, module: DefId, name: &str) -> Option<Vec<DefId>> {
        let cyclic = self.lookup_memo.cyclic.borrow();
        let by_module = cyclic.get(name)?;
        by_module
            .get(&(module, Ns::Type))
            .or_else(|| by_module.get(&(module, Ns::Value)))
            .cloned()
    }

    /// What `module` answers when no glob finds the name in the program: the last external glob (`use std::*` binds
    /// `std::name`), else the implicit child re-exports (ADR-0040), else the package's own library name.
    fn glob_fallback(
        &self,
        module: DefId,
        external: Option<Vec<String>>,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
        if let Some(mut p) = external {
            p.push(name.to_string());
            return vec![Found::External(p)];
        }
        let mut found = Vec::new();
        if !self.explicit_only.get() {
            found = self.lookup_child_reexports(module, name, ns, guard);
        }
        if found.is_empty() && ns == Ns::Type && self.own_name.as_deref() == Some(name) && self.crate_root_of(module) == self.root {
            // the package's own library name (`use app::money::cents` in a test of `app`), as the compiled test
            // crate sees it: the program root; a module or import of that name above wins, as in Rust
            found = vec![Found::Def(self.root)];
        }
        found
    }

    /// The root `crate::` names from inside `module`: its dependency crate's root, else the program root.
    /// Do the extension methods of `package` (a crate root, [`Self::crate_root_of`]) answer calls in `module`: it is
    /// `module`'s own package, or `module` imports from it (`use pkg::..`, any item or module, any alias)?
    pub fn package_visible_in(&self, module: DefId, package: DefId) -> bool {
        if self.crate_root_of(module) == package {
            return true;
        }
        let name = &self.defs.get(package).name;
        self.modules
            .get(&module)
            .is_some_and(|s| s.uses.iter().any(|u| u.segments.first() == Some(name)))
    }

    /// The crate name of a package root: a dependency's mounted name, or the program's own library name.
    pub fn package_name(&self, package: DefId) -> String {
        if package == self.root {
            return self
                .own_name
                .clone()
                .unwrap_or_else(|| "this package".to_string());
        }
        self.defs.get(package).name.clone()
    }

    pub fn crate_root_of(&self, module: DefId) -> DefId {
        let mut cur = module;
        loop {
            if self.crate_roots.contains(&cur) {
                return cur;
            }
            match self.parent_of(cur) {
                Some(p) if p != cur => cur = p,
                _ => return self.root,
            }
        }
    }

    pub(super) fn special_segment(&self, module: DefId, name: &str) -> Option<Vec<Found>> {
        let target = match name {
            "self" => Some(module),
            "crate" => Some(self.crate_root_of(module)),
            "super" => self.parent_of(module).or((self.script_root && module == self.root).then_some(module)),
            _ => return None,
        };
        Some(target.map(Found::Def).into_iter().collect())
    }

    fn lookup_direct(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let scope = &self.modules[&module];
        let mut out: Vec<Found> = scope
            .items
            .get(name)
            .into_iter()
            .flatten()
            .filter(|d| accepts(self.defs.get(**d), ns))
            .map(|d| Found::Def(*d))
            .collect();
        for u in &scope.uses {
            if u.binding == Binding::Named(name.to_string()) {
                out.extend(self.resolve_use_path(module, &u.segments, ns, guard));
            }
        }
        out
    }

    /// The lenient rule ADR-0040 retires: a module re-exports the public items of its child modules (`pub mod http`
    /// makes `crate::adapters::serve` the same function as `crate::adapters::http::serve`). The generated Rust module
    /// still declares `pub use self::child::*` for every child, so resolution stays lenient and `reexports.rs`
    /// reports (WJ0194) every use that depends on it; with `explicit_only` set this lookup is skipped.
    pub(super) fn lookup_child_reexports(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let mut out = Vec::new();
        let mut children: Vec<DefId> = self.modules[&module]
            .items
            .values()
            .flatten()
            .copied()
            .filter(|d| {
                let def = self.defs.get(*d);
                def.kind == DefKind::Module && def.is_pub && self.parent_of(*d) == Some(module)
            })
            .collect();
        children.sort();
        for child in children {
            let scope = &self.modules[&child];
            if let Some(defs) = scope.items.get(name) {
                out.extend(
                    defs.iter()
                        .filter(|d| {
                            let def = self.defs.get(**d);
                            def.is_pub && def.kind != DefKind::Module && accepts(def, ns)
                        })
                        .map(|d| Found::Def(*d)),
                );
            }
        }
        let _ = guard;
        out
    }

    /// What the globs of `module` find for `name`: a module target gives its answer for the name (a glob read:
    /// `read_key`), an enum or alias target its member; also the last external crate glob, for the fallback.
    fn glob_answers(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> (Vec<Found>, Option<Vec<String>>) {
        let mut found = Vec::new();
        let mut external_glob: Option<Vec<String>> = None;
        for u in &self.modules[&module].uses {
            if u.binding != Binding::Glob {
                continue;
            }
            for target in self.path_front(module, &u.segments, guard) {
                match target {
                    Found::Def(d) if self.defs.get(d).kind == DefKind::Module => {
                        found.extend(self.read_key(d, name, ns, guard, true))
                    }
                    Found::Def(d) => found.extend(self.member(d, name, ns, guard, 0)),
                    // an external crate does not export the extern prelude's crate roots: `use std::*` binds `fs`, never
                    // `std` itself (else the glob's own head would resolve through it, to `std::std`)
                    Found::External(p) if !EXTERN_ROOTS.contains(&name) => external_glob = Some(p),
                    Found::External(_) => {}
                }
            }
        }
        (found, external_glob)
    }

    /// Resolve `segs` as a type path whose result gets more segments: the target of a glob import or of an alias
    /// (`LookupMemo::path_front`).
    fn path_front(&self, module: DefId, segs: &[String], guard: &mut Guard) -> Vec<Found> {
        let memo = &self.lookup_memo;
        let outer = memo.path_front(true);
        let found = self.resolve_use_path(module, segs, Ns::Type, guard);
        memo.path_front(outer);
        found
    }

    /// Resolve `segs` starting from `module`'s scope; the final segment is looked up in `ns`.
    pub(crate) fn resolve_use_path(
        &self,
        module: DefId,
        segs: &[String],
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
        // the path is one window: whether a segment found nothing for good depends on every lookup made so far
        let memo = &self.lookup_memo;
        let outer = memo.window();
        let found = self.use_path(module, segs, ns, guard);
        memo.close_window(outer);
        found
    }

    fn use_path(&self, module: DefId, segs: &[String], ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let Some((first, rest)) = segs.split_first() else {
            return Vec::new();
        };
        let memo = &self.lookup_memo;
        let first_ns = if rest.is_empty() { ns } else { Ns::Type };
        // every segment but the last is the front of a longer path, and so is the last when the whole path is
        let whole = memo.at_path_front();
        memo.path_front(whole || !rest.is_empty());
        let mut cur = self.lookup_in_module(module, first, first_ns, guard);
        if cur.is_empty() && module != self.root && memo.empty_is_certain() {
            cur = self.lookup_in_module(self.root, first, first_ns, guard);
        }
        memo.path_front(whole);
        if cur.is_empty() {
            if !memo.empty_is_certain() {
                return Vec::new();
            }
            return vec![Found::External(segs.to_vec())];
        }
        for (i, seg) in rest.iter().enumerate() {
            let is_last = i + 1 == rest.len();
            let seg_ns = if is_last { ns } else { Ns::Type };
            let was_root = cur.contains(&Found::Def(self.root));
            memo.path_front(whole || !is_last);
            cur = self.step(cur, seg, seg_ns, guard);
            memo.path_front(whole);
            if cur.is_empty() && (!is_last || was_root) {
                if !memo.empty_is_certain() {
                    return Vec::new();
                }
                // A module (file) we were not given: outside the program, not a typo.
                return vec![Found::External(segs[..=i + 1].to_vec())];
            }
        }
        cur
    }

    fn step(&self, cur: Vec<Found>, seg: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let mut next = Vec::new();
        for f in cur {
            match f {
                Found::Def(d) => next.extend(self.member(d, seg, ns, guard, 0)),
                Found::External(mut p) => {
                    p.push(seg.to_string());
                    next.push(Found::External(p));
                }
            }
        }
        dedupe(next)
    }

    /// Named member of a module (scope lookup), enum (variant) or type alias (target's members).
    pub(crate) fn member(
        &self,
        def: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
        depth: u8,
    ) -> Vec<Found> {
        let d = self.defs.get(def);
        match d.kind {
            DefKind::Module => self.lookup_in_module(def, name, ns, guard),
            DefKind::Enum if ns == Ns::Value => self.variant_named(def, name),
            DefKind::TypeAlias if depth < MAX_ALIAS_DEPTH => {
                // the target's members; an alias of a type outside the program (`type F = std::fs::File`) has the
                // members of that path (`F::open` is `std::fs::File::open`)
                let Some(target) = d.alias_target.as_ref() else {
                    return Vec::new();
                };
                let segs: Vec<String> = target.split("::").map(str::to_string).collect();
                let mut out = Vec::new();
                for t in self.path_front(d.module, &segs, guard) {
                    match t {
                        Found::Def(t) => out.extend(self.member(t, name, ns, guard, depth + 1)),
                        Found::External(mut p) => {
                            p.push(name.to_string());
                            out.push(Found::External(p));
                        }
                    }
                }
                dedupe(out)
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn variant_named(&self, enum_def: DefId, name: &str) -> Vec<Found> {
        self.members
            .get(&enum_def)
            .into_iter()
            .flatten()
            .filter(|v| self.defs.get(**v).name == name)
            .map(|v| Found::Def(*v))
            .collect()
    }

    fn alias_target_def(&self, alias: DefId) -> Option<DefId> {
        let d = self.defs.get(alias);
        let target = d.alias_target.as_ref()?;
        let segs: Vec<String> = target.split("::").map(str::to_string).collect();
        match self.resolve_type_path(d.module, &segs).as_slice() {
            [Found::Def(t)] => Some(*t),
            _ => None,
        }
    }

    /// Strip type aliases: `type A = B` -> `B`'s def.
    pub fn follow_alias(&self, mut def: DefId) -> Option<DefId> {
        for _ in 0..MAX_ALIAS_DEPTH {
            if self.defs.get(def).kind != DefKind::TypeAlias {
                return Some(def);
            }
            def = self.alias_target_def(def)?;
        }
        None
    }

    /// Phase 2: bind each `impl` to its self type / trait and index impls by type.
    pub fn link_impls(&mut self) {
        self.lookup_memo.clear();
        let links: Vec<(Option<DefId>, Option<DefId>)> = self
            .impls
            .iter()
            .map(|i| {
                let ty = self
                    .single_def(i.module, &i.type_name)
                    .and_then(|d| self.follow_alias(d));
                let tr = i
                    .trait_name
                    .as_deref()
                    .and_then(|t| self.single_def(i.module, t));
                (ty, tr)
            })
            .collect();
        for (idx, (ty, tr)) in links.into_iter().enumerate() {
            self.impls[idx].self_def = ty;
            self.impls[idx].trait_def = tr.filter(|d| self.defs.get(*d).kind == DefKind::Trait);
            if let Some(t) = ty {
                self.impls_of.entry(t).or_default().push(idx);
            }
        }
    }

    fn single_def(&self, module: DefId, type_name: &str) -> Option<DefId> {
        let segs: Vec<String> = base_type_name(type_name)
            .split("::")
            .map(str::to_string)
            .collect();
        match self.resolve_type_path(module, &segs).as_slice() {
            [Found::Def(d)] => Some(*d),
            _ => None,
        }
    }
}

impl<'a> Collected<'a> {
    /// Resolve a qualified path whose last segment is in the value namespace.
    pub fn lookup_path_value(&self, module: DefId, segs: &[String]) -> Vec<Found> {
        self.resolve_use_path(module, segs, Ns::Value, &mut Vec::new())
    }
}

#[cfg(test)]
mod memo_tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::resolve::{resolve_program, DiagnosticKind, ParsedFile, Reason, Res};

    fn parsed(path: &[&str], src: &str) -> ParsedFile<'static> {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let p: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        ParsedFile::new(p, format!("{}.wj", path.join("/")).into(), program)
    }

    /// A root that globs `n` modules, each of which globs every other: a lookup of a name that is in none of them
    /// walks every path through the ring unless answers are kept.
    fn ring(n: usize) -> Vec<ParsedFile<'static>> {
        let names: Vec<String> = (0..n).map(|i| format!("m{i}")).collect();
        let mut root = String::new();
        for m in &names {
            root.push_str(&format!("mod {m}\nuse {m}::*\n"));
        }
        root.push_str("fn main() { let a = only_in_last(); let b = in_nobody() }\n");
        let mut files = vec![parsed(&[], &root)];
        for (i, m) in names.iter().enumerate() {
            let mut src = String::new();
            for (j, o) in names.iter().enumerate() {
                if j != i {
                    src.push_str(&format!("use crate::{o}::*\n"));
                }
            }
            src.push_str(&format!("pub fn f{i}() -> int {{ {i} }}\n"));
            if i + 1 == n {
                src.push_str("pub fn only_in_last() -> int { 1 }\n");
            }
            files.push(parsed(&[m.as_str()], &src));
        }
        files
    }

    fn ring_work(n: usize) -> u64 {
        let rp = resolve_program(&ring(n));
        let c = &rp.collected;
        let work = c.lookup_memo.computed.get();
        let last = format!("m{}", n - 1);
        assert!(
            c.lookup(c.root, "only_in_last", Ns::Value).iter().any(|f| matches!(f, Found::Def(d) if c.defs.get(*d).path.ends_with(&format!("{last}::only_in_last")))),
            "the name must still resolve through the globs"
        );
        for i in 0..n {
            let m = c.defs.find_one(&format!("m{i}")).expect("ring module");
            assert_eq!(
                c.lookup(m, "only_in_last", Ns::Value).len(),
                1,
                "m{i} sees the one `only_in_last`"
            );
            assert!(
                c.lookup(m, "in_nobody", Ns::Value).is_empty(),
                "m{i} finds no `in_nobody`"
            );
        }
        work
    }

    // Must-fail: answer each module on its own (a guard-only walk, or a memo that keeps only answers no cycle cut) and
    // the count grows with the number of paths through the ring (n = 7: about 2400 for `in_nobody` alone, factorial
    // in n), far past both checks below.
    #[test]
    fn a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size() {
        // Whole-program work: every name the resolver asks for, in every module. Each (module, name, namespace) is
        // computed once, so it grows with modules x names, about n * n here.
        let (small, large) = (ring_work(4), ring_work(8));
        let bound = |n: usize| (8 * n * n) as u64;
        eprintln!("lookups computed: ring of 4: {small}, ring of 8: {large}");
        assert!(
            small <= bound(4),
            "{small} lookups computed for a ring of 4 globbing modules (bound {})",
            bound(4)
        );
        assert!(
            large <= bound(8),
            "{large} lookups computed for a ring of 8 globbing modules (bound {})",
            bound(8)
        );
        // doubling the ring at most quadruples the work (quadratic, not factorial)
        assert!(
            large <= 5 * small,
            "ring of 8: {large} lookups, ring of 4: {small}; the work grows faster than n^2"
        );
    }

    /// Modules from (path, source) pairs under a root that declares them.
    fn program(mods: &[(&str, &str)]) -> Vec<ParsedFile<'static>> {
        let mut root = String::new();
        for (m, _) in mods {
            root.push_str(&format!("mod {m}\n"));
        }
        root.push_str("fn main() { }\n");
        let mut files = vec![parsed(&[], Box::leak(root.into_boxed_str()))];
        for (m, src) in mods {
            files.push(parsed(&[*m], src));
        }
        files
    }

    fn paths(c: &Collected<'_>, found: &[Found]) -> Vec<String> {
        let mut out: Vec<String> = found
            .iter()
            .map(|f| match f {
                Found::Def(d) => c.defs.get(*d).path.clone(),
                Found::External(p) => p.join("::"),
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn two_globs_into_a_ring_stay_ambiguous_from_every_member() {
        // a -> b -> c -> a is a ring; a also globs x and c also globs y, and x and y each define `g`: every member of
        // the ring reaches both, so `g` is ambiguous from each of them, as it is from a walk of each module alone
        let rp = resolve_program(&program(&[
            ("a", "use crate::b::*\nuse crate::x::*\n"),
            ("b", "use crate::c::*\nfn h() -> int { g() }\n"),
            ("c", "use crate::a::*\nuse crate::y::*\n"),
            ("x", "pub fn g() -> int { 1 }\n"),
            ("y", "pub fn g() -> int { 2 }\n"),
        ]));
        let c = &rp.collected;
        for m in ["a", "b", "c"] {
            let d = c.defs.find_one(m).expect("module");
            assert_eq!(
                paths(c, &c.lookup(d, "g", Ns::Value)),
                ["x::g", "y::g"],
                "`g` from {m}"
            );
        }
        assert_eq!(
            rp.report.ambiguous, 1,
            "the call `g()` in b is ambiguous: {:?}",
            rp.report.diagnostics
        );
    }

    #[test]
    fn an_item_in_a_ring_member_shadows_its_globs_and_one_def_reached_twice_is_one_answer() {
        // b defines `g` itself: b answers its own `g`, never the ones its globs reach; a and c reach b's `g` and x's
        // `g` (two defs: ambiguous); `k` is reached from every member through two globs, and is one answer
        let rp = resolve_program(&program(&[
            ("a", "use crate::b::*\nuse crate::x::*\n"),
            (
                "b",
                "use crate::c::*\nuse crate::x::*\npub fn g() -> int { 0 }\n",
            ),
            ("c", "use crate::a::*\n"),
            ("x", "pub fn g() -> int { 1 }\npub fn k() -> int { 2 }\n"),
        ]));
        let c = &rp.collected;
        let (a, b, cm) = (
            c.defs.find_one("a").unwrap(),
            c.defs.find_one("b").unwrap(),
            c.defs.find_one("c").unwrap(),
        );
        assert_eq!(paths(c, &c.lookup(b, "g", Ns::Value)), ["b::g"]);
        assert_eq!(paths(c, &c.lookup(a, "g", Ns::Value)), ["b::g", "x::g"]);
        assert_eq!(paths(c, &c.lookup(cm, "g", Ns::Value)), ["b::g", "x::g"]);
        for m in [a, b, cm] {
            assert_eq!(paths(c, &c.lookup(m, "k", Ns::Value)), ["x::k"]);
        }
    }

    #[test]
    fn a_ring_with_an_external_glob_answers_the_external_path_from_every_member() {
        // nothing in the program has `HashMap`; a globs `std::collections`: a and b both answer the external path
        let rp = resolve_program(&program(&[
            ("a", "use crate::b::*\nuse std::collections::*\n"),
            ("b", "use crate::a::*\n"),
        ]));
        let c = &rp.collected;
        for m in ["a", "b"] {
            let d = c.defs.find_one(m).expect("module");
            assert_eq!(
                paths(c, &c.lookup(d, "HashMap", Ns::Type)),
                ["std::collections::HashMap"],
                "from {m}"
            );
        }
    }

    #[test]
    fn an_answer_cut_by_a_cycle_is_not_kept_for_other_callers() {
        // a globs b, b globs a: looking `g` up from `a` must find b's `g`, and from `b` must find it too
        let files = vec![
            parsed(&[], "mod a\nmod b\nfn main() { }\n"),
            parsed(&["a"], "use crate::b::*\npub fn fa() -> int { 1 }\n"),
            parsed(&["b"], "use crate::a::*\npub fn g() -> int { 2 }\n"),
        ];
        let rp = resolve_program(&files);
        let c = &rp.collected;
        let a = c.defs.find_one("a").expect("a");
        let b = c.defs.find_one("b").expect("b");
        assert_eq!(c.lookup(a, "g", Ns::Value).len(), 1);
        assert_eq!(c.lookup(b, "g", Ns::Value).len(), 1);
        assert_eq!(c.lookup(b, "fa", Ns::Value).len(), 1);
        assert_eq!(c.lookup(a, "nope", Ns::Value).len(), 0);
    }

    #[test]
    fn a_named_import_back_into_an_answered_component_reads_its_answer() {
        // The root globs b, then a; b defines `g`, a imports `crate::b::g` by name. Solving `g` from the root answers
        // b first; a's named import then looks b up during the same solve and must read b's answer, not a cycle cut
        // (b's key stayed on the guard), which would keep an empty `g` for a for good.
        let files = vec![
            parsed(
                &[],
                "mod a\nmod b\nuse crate::b::*\nuse crate::a::*\nfn main() { g() }\n",
            ),
            parsed(&["a"], "use crate::b::g\nfn h() { g() }\n"),
            parsed(&["b"], "pub fn g() { }\n"),
        ];
        let rp = resolve_program(&files);
        let c = &rp.collected;
        let a = c.defs.find_one("a").expect("a");
        // the root first, from an empty memo, whatever order the whole-program resolve took
        c.lookup_memo.clear();
        assert_eq!(
            paths(c, &c.lookup(c.root, "g", Ns::Value)),
            ["b::g"],
            "`g` from the root"
        );
        assert_eq!(
            paths(c, &c.lookup(a, "g", Ns::Value)),
            ["b::g"],
            "`g` from a, after the root"
        );
    }

    /// The root globs a, then b; b defines `g`; a imports `crate::g` by name, so a's `g` runs through the root's.
    fn named_import_cycle() -> Vec<ParsedFile<'static>> {
        vec![
            parsed(
                &[],
                "mod a\nmod b\nuse crate::a::*\nuse crate::b::*\nfn main() { g() }\n",
            ),
            parsed(&["a"], "use crate::g\nfn h() { g() }\n"),
            parsed(&["b"], "pub fn g() { }\n"),
        ]
    }

    /// The answers for `g` from the root and from a, looked up from an empty memo in the order given.
    fn named_import_cycle_answers(root_first: bool) -> (Vec<String>, Vec<String>) {
        let rp = resolve_program(&named_import_cycle());
        let c = &rp.collected;
        let a = c.defs.find_one("a").expect("a");
        c.lookup_memo.clear();
        let order = if root_first { [c.root, a] } else { [a, c.root] };
        let mut found: HashMap<DefId, Vec<String>> = HashMap::new();
        for m in order {
            found.insert(m, paths(c, &c.lookup(m, "g", Ns::Value)));
        }
        // a second lookup reads the memo: it must give the same answers
        for m in order {
            assert_eq!(
                paths(c, &c.lookup(m, "g", Ns::Value)),
                found[&m],
                "a repeated lookup from the memo"
            );
        }
        (
            found.remove(&c.root).expect("root"),
            found.remove(&a).expect("a"),
        )
    }

    // Must-fail: answer by entry point (cut the cycle where the walk happens to meet it) and the root, looked up first,
    // also answers the outside path `crate::g` for a's import, which a lookup from a never does.
    #[test]
    fn a_named_import_cycle_through_the_root_answers_the_same_when_the_root_is_looked_up_first() {
        // The root's `g` and a's `g` are one component: a's `use crate::g` reads the root, whose glob of a reads a.
        // Its least fixed point is b's `g` for both (the root's glob of b finds it, and a's import reads the root),
        // which is also what rustc resolves. No rule for "nothing found" applies to a result that is not empty, so
        // the outside path `crate::g` is never an answer.
        let (root, a) = named_import_cycle_answers(true);
        assert_eq!(root, ["b::g"], "`g` from the root, looked up first");
        assert_eq!(a, ["b::g"], "`g` from a, after the root");
    }

    // Must-fail: as above, with the entry at a.
    #[test]
    fn a_named_import_cycle_through_the_root_answers_the_same_when_the_module_is_looked_up_first() {
        let (root, a) = named_import_cycle_answers(false);
        assert_eq!(root, ["b::g"], "`g` from the root, after a");
        assert_eq!(a, ["b::g"], "`g` from a, looked up first");
    }

    /// The root t globs n, then s. n globs d; d imports `crate::k::g` by name and globs e; k globs d and f; s globs k;
    /// e and f define `g`. k's glob of d meets d's named import back into k: a cycle through k, which t reaches at d
    /// (through n) before it reaches k (through s).
    fn named_import_cycle_behind_globs() -> Vec<ParsedFile<'static>> {
        vec![
            parsed(
                &[],
                "mod n\nmod d\nmod e\nmod k\nmod f\nmod s\nuse crate::n::*\nuse crate::s::*\nfn main() { }\n",
            ),
            parsed(&["n"], "use crate::d::*\n"),
            parsed(&["d"], "use crate::k::g\nuse crate::e::*\n"),
            parsed(&["e"], "pub fn g() { }\n"),
            parsed(&["k"], "use crate::d::*\nuse crate::f::*\n"),
            parsed(&["f"], "pub fn g() { }\n"),
            parsed(&["s"], "use crate::k::*\n"),
        ]
    }

    /// The seven modules of `named_import_cycle_behind_globs`, the root (t) first.
    fn behind_globs_modules(c: &Collected<'_>) -> Vec<(&'static str, DefId)> {
        let mut mods = vec![("t", c.root)];
        for m in ["n", "d", "e", "k", "f", "s"] {
            mods.push((m, c.defs.find_one(m).expect("module")));
        }
        mods
    }

    // Must-fail: answer by entry point and k depends on where its cycle with d is cut: entered at k, d's import of
    // `crate::k::g` is cut (empty), d falls to its glob of e, and k answers `[e::g, f::g]`; entered at d, k answers
    // `[f::g]`. The component has one answer: d's `g` is k's `g` (a named import shadows d's glob of e, so e's `g`
    // never enters), and k's `g` is what its globs of d and f find: f's `g`.
    #[test]
    fn a_cyclic_answer_from_earlier_in_a_solve_is_computed_again_by_a_module_on_its_cycle() {
        let rp = resolve_program(&named_import_cycle_behind_globs());
        let c = &rp.collected;
        let k = c.defs.find_one("k").expect("k");
        for (label, order) in [
            ("k alone", vec![k]),
            ("t, then k", vec![c.root, k]),
            ("k, then t, then k", vec![k, c.root, k]),
        ] {
            c.lookup_memo.clear();
            let mut last = Vec::new();
            for m in order {
                last = paths(c, &c.lookup(m, "g", Ns::Value));
            }
            assert_eq!(last, ["f::g"], "`g` from k, lookup order: {label}");
        }
        c.lookup_memo.clear();
        assert_eq!(
            paths(c, &c.lookup(c.root, "g", Ns::Value)),
            ["f::g"],
            "`g` from t"
        );
    }

    // Must-fail: any answer that depends on the entry point (a cut at the first key met again, or an answer kept
    // with the guard it was computed under) differs between some of the 5040 orders, or between the first and the
    // repeated lookup.
    #[test]
    fn a_named_import_cycle_behind_globs_answers_every_module_the_same_in_every_lookup_order() {
        let rp = resolve_program(&named_import_cycle_behind_globs());
        let c = &rp.collected;
        let mods = behind_globs_modules(c);
        // each module looked up alone, from an empty memo
        let fresh: Vec<Vec<String>> = mods
            .iter()
            .map(|&(_, m)| {
                c.lookup_memo.clear();
                paths(c, &c.lookup(m, "g", Ns::Value))
            })
            .collect();
        let at = |name: &str| mods.iter().position(|(m, _)| *m == name).expect("module");
        // d's `g` is k's (its named import), k's is f's (its globs of d and f); n, s and t reach only those
        for m in ["k", "s", "d", "n", "t"] {
            assert_eq!(fresh[at(m)], ["f::g"], "`g` from {m} alone");
        }
        assert_eq!(fresh[at("e")], ["e::g"], "`g` from e alone");
        assert_eq!(fresh[at("f")], ["f::g"], "`g` from f alone");
        // every order of the seven lookups (Heap's algorithm), each from an empty memo, then each again from the memo
        let mut order: Vec<usize> = (0..mods.len()).collect();
        let mut counters = vec![0usize; order.len()];
        let check = |order: &[usize]| {
            c.lookup_memo.clear();
            for pass in ["first", "repeated"] {
                for &i in order {
                    let (name, m) = mods[i];
                    assert_eq!(
                        paths(c, &c.lookup(m, "g", Ns::Value)),
                        fresh[i],
                        "`g` from {name}, {pass} lookup, order {:?}",
                        order.iter().map(|&j| mods[j].0).collect::<Vec<_>>()
                    );
                }
            }
        };
        check(&order);
        let mut i = 0;
        while i < order.len() {
            if counters[i] < i {
                if i % 2 == 0 {
                    order.swap(0, i);
                } else {
                    order.swap(counters[i], i);
                }
                check(&order);
                counters[i] += 1;
                i = 0;
            } else {
                counters[i] = 0;
                i += 1;
            }
        }
    }

    // Must-fail: judge every member of a component by the root's guard position (b's `use crate::a::g` is cut when
    // the walk enters at b, and read when it enters at a) and b alone answers `[e::g, f::g]` while b after a answers
    // `[f::g]`.
    #[test]
    fn a_named_import_and_a_glob_of_the_same_module_answer_the_same_from_either_entry() {
        // a globs b, then f; b imports `crate::a::g` by name, and globs a, then e; e and f define `g`. b's `g` is
        // a's `g` (its named import shadows its globs, so e's `g` never enters), and a's `g` is what its globs of b
        // and f find: f's `g`. One component, one answer, whichever module the lookup enters by.
        let rp = resolve_program(&program(&[
            ("a", "use crate::b::*\nuse crate::f::*\n"),
            ("b", "use crate::a::g\nuse crate::a::*\nuse crate::e::*\n"),
            ("e", "pub fn g() { }\n"),
            ("f", "pub fn g() { }\n"),
        ]));
        let c = &rp.collected;
        let (a, b) = (
            c.defs.find_one("a").expect("a"),
            c.defs.find_one("b").expect("b"),
        );
        for (label, order) in [
            ("b alone", vec![b]),
            ("a, then b", vec![a, b]),
            ("b, then a, then b", vec![b, a, b]),
            ("a alone", vec![a]),
            ("b, then a", vec![b, a]),
            ("a, then b, then a", vec![a, b, a]),
        ] {
            c.lookup_memo.clear();
            let mut last = Vec::new();
            for m in order {
                last = paths(c, &c.lookup(m, "g", Ns::Value));
            }
            assert_eq!(last, ["f::g"], "`g`, lookup order: {label}");
        }
    }

    /// The answer for `g` (a value) from each of `modules`, asked in each of `orders` from an empty memo: every one
    /// must be `expected`.
    fn assert_g_in_every_order(
        files: &[ParsedFile<'static>],
        orders: &[&[&str]],
        expected: &[&str],
    ) {
        let rp = resolve_program(files);
        let c = &rp.collected;
        for order in orders {
            c.lookup_memo.clear();
            for m in *order {
                let d = c.defs.find_one(m).expect("module");
                assert_eq!(
                    paths(c, &c.lookup(d, "g", Ns::Value)),
                    expected,
                    "`g` from {m}, lookup order {order:?}"
                );
            }
        }
    }

    /// The unresolved-import diagnostics of `files`, sorted.
    fn bad_imports(files: &[ParsedFile<'static>]) -> Vec<String> {
        let rp = resolve_program(files);
        let mut out: Vec<String> = rp
            .report
            .diagnostics
            .iter()
            .filter(|d| d.kind == DiagnosticKind::BadImport)
            .map(|d| d.message.clone())
            .collect();
        out.sort();
        out
    }

    const BOTH_ORDERS: &[&[&str]] = &[&["m", "q"], &["q", "m"], &["m", "q", "m"], &["q", "m", "q"]];

    // Must-fail: let m's named import step aside while q is still empty (m takes its glob of e), and keep that
    // answer when q's fallback then fills the import: both modules answer `[e::g, std::collections::g]`, in every
    // order, and `g` binds to e's.
    #[test]
    fn an_external_glob_fallback_fills_a_named_import_on_its_cycle_before_anything_it_shadows() {
        // m imports `g` by name from q, and globs e, which defines `g`; q globs m and `std::collections`. q's `g` is
        // m's `g` or, when that finds nothing, `std::collections::g`. m's `g` is its named import: q's `g`. The
        // import shadows m's glob of e, so e's `g` is no answer of either.
        assert_g_in_every_order(
            &program(&[
                ("m", "use crate::q::g\nuse crate::e::*\n"),
                ("q", "use crate::m::*\nuse std::collections::*\n"),
                ("e", "pub fn g() { }\n"),
            ]),
            BOTH_ORDERS,
            &["std::collections::g"],
        );
    }

    // Must-fail: as above; both modules answer `[e::g, q::sub::g]`, an ambiguity the program does not have.
    #[test]
    fn a_child_module_fallback_fills_a_named_import_on_its_cycle_before_anything_it_shadows() {
        // the same program with a public child module of q in place of the external glob: q re-exports its child's
        // `g` (ADR-0040), and m's import finds that
        assert_g_in_every_order(
            &program(&[
                ("m", "use crate::q::g\nuse crate::e::*\n"),
                (
                    "q",
                    "use crate::m::*\npub mod sub {\n    pub fn g() { }\n}\n",
                ),
                ("e", "pub fn g() { }\n"),
            ]),
            BOTH_ORDERS,
            &["q::sub::g"],
        );
    }

    fn two_named_imports_of_each_other() -> Vec<ParsedFile<'static>> {
        program(&[
            ("m", "use crate::q::g\nuse crate::e::*\n"),
            ("q", "use crate::m::g\nuse crate::f::*\n"),
            ("e", "pub fn g() { }\n"),
            ("f", "pub fn g() { }\n"),
        ])
    }

    // Must-fail: cut the cycle where the walk meets it and m answers `[e::g]` when asked first and `[f::g]` after q;
    // let both imports step aside at once and both modules answer `[e::g, f::g]`.
    #[test]
    fn two_named_imports_of_each_other_are_unresolved_and_take_nothing_they_shadow() {
        // m imports `g` from q and q imports `g` from m: neither import names anything. Each shadows its module's
        // glob, so neither e's nor f's `g` is taken in its place.
        assert_g_in_every_order(&two_named_imports_of_each_other(), BOTH_ORDERS, &[]);
        // and each is reported, with its cycle
        assert_eq!(
            bad_imports(&two_named_imports_of_each_other()),
            [
                "unresolved import `crate::m::g`: import `g` in crate::q resolves only through itself (q → m → q)",
                "unresolved import `crate::q::g`: import `g` in crate::m resolves only through itself (m → q → m)",
            ]
        );
    }

    // Must-fail: apply "the import found nothing" to c's import while h is still empty and c answers `[z::g]`, which
    // h's glob then hands back to the import: an answer that rests on itself.
    #[test]
    fn a_named_import_only_its_own_module_could_answer_is_unresolved() {
        // c imports `g` by name from h, whose only source of `g` is its glob of c; c also globs z, which defines `g`
        // and `k`. The import shadows c's glob of z for `g`, and names nothing. `k` is not imported by name: both
        // modules find z's.
        let files = program(&[
            ("c", "use crate::h::g\nuse crate::z::*\n"),
            ("h", "use crate::c::*\n"),
            ("z", "pub fn g() { }\npub fn k() { }\n"),
        ]);
        let orders: &[&[&str]] = &[&["c", "h"], &["h", "c"], &["c", "h", "c"]];
        assert_g_in_every_order(&files, orders, &[]);
        let rp = resolve_program(&files);
        let c = &rp.collected;
        for m in ["c", "h"] {
            let d = c.defs.find_one(m).expect("module");
            assert_eq!(
                paths(c, &c.lookup(d, "k", Ns::Value)),
                ["z::k"],
                "`k` from {m}"
            );
        }
        // the import is reported, with its cycle; nothing else in the program is
        assert_eq!(
            bad_imports(&files),
            ["unresolved import `crate::h::g`: import `g` in crate::c resolves only through itself (c → h → c)"]
        );
    }

    // Must-fail: file the answers of a component when a fallback has made it reach a key that is still open below
    // it, or solve the larger component again from nothing, and `W` from w or `A` from m differs with the key asked
    // first.
    #[test]
    fn a_component_that_grows_after_a_fallback_answers_the_same_from_the_key_below_and_the_key_above(
    ) {
        // m globs the alias `q::T`, and e, which defines the enum `W`; q globs m and has `T` only through its child
        // module (ADR-0040): `type T = crate::w::W`; w globs m. `T` in q and in m is a component of its own until q's
        // fallback answers the alias. Then m's glob of `q::T` reads `W` in w, which reads `W` in m, which reads `T`
        // in q: the component grows. Asked for `T` in q first, the new keys join above it; asked for `W` in w first,
        // the component reaches that key, open below it.
        let rp = resolve_program(&program(&[
            ("m", "use crate::q::T::*\nuse crate::e::*\n"),
            (
                "q",
                "use crate::m::*\npub mod sub {\n    pub type T = crate::w::W\n}\n",
            ),
            ("w", "use crate::m::*\n"),
            ("e", "pub enum W { A }\n"),
        ]));
        let c = &rp.collected;
        let keys: [(&str, &str, Ns, &[&str]); 5] = [
            ("m", "A", Ns::Value, &["e::W::A"]),
            ("w", "W", Ns::Type, &["e::W"]),
            ("q", "T", Ns::Type, &["q::sub::T"]),
            ("m", "T", Ns::Type, &[]),
            ("m", "W", Ns::Type, &["e::W"]),
        ];
        for first in 0..keys.len() {
            for second in 0..keys.len() {
                c.lookup_memo.clear();
                for i in [first, second, 0, 1, 2, 3, 4] {
                    let (m, name, ns, expected) = keys[i];
                    let d = c.defs.find_one(m).expect("module");
                    assert_eq!(
                        paths(c, &c.lookup(d, name, ns)),
                        expected,
                        "`{name}` from {m}, asked after keys {first} and {second}"
                    );
                }
            }
        }
    }

    // Must-fail: let a key that is still open answer the front of a longer path with its outside paths too, and
    // `a` in m grows without end: `std::a`, then `std::a::a` through `use a::a`, then `std::a::a::a`.
    #[test]
    fn a_path_whose_head_is_its_own_import_with_an_outside_answer_has_a_finite_answer() {
        let rp = resolve_program(&program(&[("m", "use a::a\nuse std::a\n")]));
        let c = &rp.collected;
        let m = c.defs.find_one("m").expect("m");
        assert_eq!(paths(c, &c.lookup(m, "a", Ns::Type)), ["std::a"]);
        assert_eq!(
            paths(c, &c.lookup(m, "a", Ns::Type)),
            ["std::a"],
            "a repeated lookup from the memo"
        );
    }

    /// A chain of `levels` diamonds under a top module t: level i has a and b, which both glob c; c globs h, which
    /// imports `g` by name from c (a cycle at every level), and c globs the a and b of the next level. The last c
    /// globs z, which defines `g`. There are 2^levels paths from t to z.
    ///
    /// With `import_in_c` the cycle is turned around: c imports `g` by name from h, which globs c. That import names
    /// nothing (h has `g` only through c).
    fn diamond_chain(levels: usize, import_in_c: bool) -> Vec<ParsedFile<'static>> {
        let mut mods: Vec<(String, String)> = vec![(
            "t".to_string(),
            "use crate::a1::*\nuse crate::b1::*\n".to_string(),
        )];
        for i in 1..=levels {
            let below = if i == levels {
                "use crate::z::*\n".to_string()
            } else {
                format!("use crate::a{0}::*\nuse crate::b{0}::*\n", i + 1)
            };
            mods.push((format!("a{i}"), format!("use crate::c{i}::*\n")));
            mods.push((format!("b{i}"), format!("use crate::c{i}::*\n")));
            if import_in_c {
                mods.push((format!("c{i}"), format!("use crate::h{i}::g\n{below}")));
                mods.push((format!("h{i}"), format!("use crate::c{i}::*\n")));
            } else {
                mods.push((format!("c{i}"), format!("use crate::h{i}::*\n{below}")));
                mods.push((format!("h{i}"), format!("use crate::c{i}::g\n")));
            }
        }
        mods.push(("z".to_string(), "pub fn g() { }\n".to_string()));
        let mut root = String::new();
        for (m, _) in &mods {
            root.push_str(&format!("mod {m}\n"));
        }
        root.push_str("fn main() { }\n");
        let mut files = vec![parsed(&[], Box::leak(root.into_boxed_str()))];
        for (m, src) in &mods {
            files.push(parsed(
                &[m.as_str()],
                Box::leak(src.clone().into_boxed_str()),
            ));
        }
        files
    }

    /// The evaluations one lookup of `g` from t costs on a chain of `levels` diamonds, from an empty memo.
    fn diamond_chain_work(levels: usize) -> u64 {
        let rp = resolve_program(&diamond_chain(levels, false));
        let c = &rp.collected;
        let t = c.defs.find_one("t").expect("t");
        c.lookup_memo.clear();
        let before = c.lookup_memo.computed.get();
        assert_eq!(
            paths(c, &c.lookup(t, "g", Ns::Value)),
            ["z::g"],
            "`g` from t through {levels} diamonds"
        );
        let work = c.lookup_memo.computed.get() - before;
        // every module of the chain has the one answer, and reads it from the memo
        for i in 1..=levels {
            for m in ["a", "b", "c", "h"] {
                let d = c.defs.find_one(&format!("{m}{i}")).expect("module");
                assert_eq!(
                    paths(c, &c.lookup(d, "g", Ns::Value)),
                    ["z::g"],
                    "`g` from {m}{i}"
                );
            }
        }
        assert_eq!(
            c.lookup_memo.computed.get() - before,
            work,
            "the lookup from t answered every module of the chain"
        );
        work
    }

    // Must-fail: compute a cyclic answer again for each guard it is reached under (c's cycle with h at every level,
    // reached through a and through b) and the count doubles with every level: 2^20 at 20 levels, against a bound
    // of 336.
    #[test]
    fn a_chain_of_diamonds_with_a_cycle_at_every_level_is_resolved_in_linear_work() {
        // Each level has four modules and six import lines, and costs a fixed number of evaluations: one per key,
        // plus the repeats of its cycle (nine in all).
        let (ten, twenty) = (diamond_chain_work(10), diamond_chain_work(20));
        let bound = |levels: usize| (16 * levels + 16) as u64;
        eprintln!("lookups computed: 10 diamonds: {ten}, 20 diamonds: {twenty}");
        assert!(
            ten <= bound(10),
            "{ten} lookups computed for a chain of 10 diamonds (bound {})",
            bound(10)
        );
        assert!(
            twenty <= bound(20),
            "{twenty} lookups computed for a chain of 20 diamonds (bound {})",
            bound(20)
        );
        // doubling the chain doubles the work (linear, not 2^levels); the slack is for the fixed cost of the root
        assert!(
            twenty <= 2 * ten + 16,
            "20 diamonds: {twenty} lookups, 10 diamonds: {ten}; the work grows faster than the chain"
        );
    }

    // Must-fail: cut each cycle where the walk meets it and every module answers `[z::g]` with no report: c's import
    // then names what c's own glob found, an answer that rests on itself.
    #[test]
    fn a_chain_of_diamonds_whose_named_imports_resolve_only_through_themselves_reports_each() {
        let files = diamond_chain(3, true);
        assert_eq!(
            bad_imports(&files),
            [
                "unresolved import `crate::h1::g`: import `g` in crate::c1 resolves only through itself (c1 → h1 → c1)",
                "unresolved import `crate::h2::g`: import `g` in crate::c2 resolves only through itself (c2 → h2 → c2)",
                "unresolved import `crate::h3::g`: import `g` in crate::c3 resolves only through itself (c3 → h3 → c3)",
            ]
        );
        let rp = resolve_program(&files);
        let c = &rp.collected;
        for m in ["t", "a1", "c1", "h1", "c3", "h3"] {
            let d = c.defs.find_one(m).expect("module");
            assert_eq!(
                paths(c, &c.lookup(d, "g", Ns::Value)),
                [] as [&str; 0],
                "`g` from {m}"
            );
        }
    }

    /// A small program from a seed: up to six modules with glob imports, named imports and paths through each
    /// other, through the root and through an outside crate, in cycles more often than not.
    fn seeded_program(state: &mut u64) -> Vec<(String, String)> {
        let mut below = |n: usize| {
            *state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((*state >> 33) % n as u64) as usize
        };
        let n = 2 + below(5);
        let mut mods = Vec::new();
        for i in 0..n {
            let mut src = String::new();
            for _ in 0..below(4) {
                let (m, o) = (below(n), below(n));
                src.push_str(&match below(12) {
                    0..=3 => format!("use crate::m{m}::*\n"),
                    4 => format!("use m{m}::*\n"),
                    5..=6 => format!("use crate::m{m}::g\n"),
                    7 => "use crate::g\n".to_string(),
                    8 => "use std::q::*\n".to_string(),
                    9 => format!("use crate::m{m}::m{o}::g\n"),
                    10 => format!("use m{m}::m{o}::*\n"),
                    _ => "use crate::*\n".to_string(),
                });
            }
            if below(4) == 0 {
                src.push_str("pub fn g() { }\n");
            }
            mods.push((format!("m{i}"), src));
        }
        mods
    }

    // Must-fail: any answer that depends on the entry point differs between two orders on some of these programs
    // (most of them have an import cycle through `g`).
    #[test]
    fn seeded_programs_answer_every_module_the_same_in_every_lookup_order() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..300 {
            let mods = seeded_program(&mut state);
            let mut root = String::new();
            for (m, _) in &mods {
                root.push_str(&format!("mod {m}\n"));
            }
            root.push_str("fn main() { }\n");
            let mut files = vec![parsed(&[], Box::leak(root.into_boxed_str()))];
            for (m, src) in &mods {
                files.push(parsed(
                    &[m.as_str()],
                    Box::leak(src.clone().into_boxed_str()),
                ));
            }
            let rp = resolve_program(&files);
            let c = &rp.collected;
            let mut keys = vec![c.root];
            for (m, _) in &mods {
                keys.push(c.defs.find_one(m).expect("module"));
            }
            // each module alone, from an empty memo
            let fresh: Vec<Vec<Found>> = keys
                .iter()
                .map(|&m| {
                    c.lookup_memo.clear();
                    c.lookup(m, "g", Ns::Value)
                })
                .collect();
            // then in rotated and reversed orders, each from an empty memo, and each again from the memo
            for turn in 0..2 * keys.len() {
                let mut order: Vec<usize> = (0..keys.len()).collect();
                order.rotate_left(turn % keys.len());
                if turn >= keys.len() {
                    order.reverse();
                }
                c.lookup_memo.clear();
                for pass in ["first", "repeated"] {
                    for &i in &order {
                        assert_eq!(
                            c.lookup(keys[i], "g", Ns::Value),
                            fresh[i],
                            "program {round}, module {i}, {pass} lookup, order {order:?}: {mods:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_ring_with_two_external_globs_answers_both_paths_and_is_not_ambiguous() {
        // a globs `std::collections`, b globs `std::fmt`, and they glob each other. No glob finds `HashMap` in the
        // program, so the ring answers every member's external fallback, from either member. External answers never
        // make an ambiguity: downstream they collapse to one outside path (`found_to_res`).
        let rp = resolve_program(&program(&[
            ("a", "use crate::b::*\nuse std::collections::*\n"),
            ("b", "use crate::a::*\nuse std::fmt::*\n"),
        ]));
        let c = &rp.collected;
        for m in ["a", "b"] {
            let d = c.defs.find_one(m).expect("module");
            let found = c.lookup(d, "HashMap", Ns::Type);
            assert_eq!(
                paths(c, &found),
                ["std::collections::HashMap", "std::fmt::HashMap"],
                "from {m}"
            );
            assert!(
                matches!(
                    super::super::paths::found_to_res(found, "HashMap"),
                    Res::Unresolved(Reason::External(_))
                ),
                "from {m}: two external answers must stay one outside path"
            );
        }
    }
}
