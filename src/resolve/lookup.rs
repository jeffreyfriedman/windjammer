//! Scope lookup: items, imports (explicit, aliased, glob, re-exported) and `crate`/`self`/`super`.
//!
//! Lookup is lazy and cycle-guarded; it never consults methods (those live in impls).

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

type Guard = Vec<(DefId, String, Ns)>;

/// A lookup answer per name, keyed by (module, namespace, `explicit_only`): a hit borrows the name and allocates nothing.
type ByName<T> = HashMap<String, HashMap<(DefId, Ns, bool), T>>;

/// The guard positions a computation cut at (read a key on the guard as empty) or leaned on through an answer it read
/// that did: sorted, without repeats. Positions are only compared with the guard as it stands; a position whose frame
/// has closed is never read as a live one (`Reuse`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Cuts(Vec<usize>);

impl Cuts {
    fn add(&mut self, at: usize) {
        if let Err(i) = self.0.binary_search(&at) {
            self.0.insert(i, at);
        }
    }

    fn join(&mut self, other: &Cuts) {
        for &at in &other.0 {
            self.add(at);
        }
    }

    /// The cuts at frames below `slot`.
    fn below(&self, slot: usize) -> Cuts {
        Cuts(self.0.iter().copied().take_while(|&at| at < slot).collect())
    }

    fn lowest(&self) -> Option<usize> {
        self.0.first().copied()
    }

    fn highest(&self) -> Option<usize> {
        self.0.last().copied()
    }
}

/// When an answer may be read again instead of computed: recorded with the answer when its component is answered,
/// and changed only when a frame it leans on closes. Nothing is inferred later from guard positions whose frames have
/// closed and been reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reuse {
    /// Not answered yet: the module is on the solve's stack (Tarjan), its key on the guard.
    Open,
    /// No cut: the same from any guard.
    Always,
    /// Cut only at its own frames (a cycle back to one of its keys): what a fresh lookup computes. A caller with keys
    /// on the guard may stand on that cycle and see it cut elsewhere, so it is read only from an empty guard.
    FromEmptyGuard,
    /// Cut only at frames still open below its own, the highest at this guard position: read while that frame (and so
    /// every frame below it) is open, and the reader inherits the cuts.
    WhileOpen(usize),
    /// Never read again: it cut at an open ancestor and at its own frames (once those close, no guard state matches
    /// the one it was computed under), or a frame it leaned on has closed.
    Never,
}

impl Reuse {
    /// The reuse of an answer computed with its key at guard position `slot` and cut at `cuts`.
    fn of(cuts: &Cuts, slot: usize) -> Reuse {
        match (cuts.lowest(), cuts.highest()) {
            (Some(low), _) if low >= slot => Reuse::FromEmptyGuard,
            (_, Some(high)) if high < slot => Reuse::WhileOpen(high),
            (Some(_), _) => Reuse::Never,
            (None, _) => Reuse::Always,
        }
    }
}

/// The memo of `lookup_in_module` (docs/design/resolve-lookup-memo.md). Glob imports are solved per strongly connected
/// component of the glob graph, so each (module, name, namespace) is computed once.
pub(crate) struct LookupMemo {
    /// Answers kept for good (`Reuse::Always`, `cyclic` false; `Reuse::FromEmptyGuard`, `cyclic` true). An acyclic
    /// answer is the same from any caller; a cyclic one is read only from an empty guard, and other callers compute it
    /// again.
    done: RefCell<ByName<(Vec<Found>, bool)>>,
    /// Answers that lean on cuts at open frames below their own (`Reuse::WhileOpen`): valid while the highest of those
    /// frames is open, dropped when it closes. A lookup that reads one inherits its cuts.
    provisional: RefCell<ByName<(Vec<Found>, Cuts)>>,
    /// The cuts of the current measurement (`cuts_of`).
    cuts: RefCell<Cuts>,
    /// Lookups computed (not answered from the memo): the bound the must-fail test pins.
    pub(crate) computed: Cell<u64>,
}

impl Default for LookupMemo {
    fn default() -> Self {
        LookupMemo {
            done: Default::default(),
            provisional: Default::default(),
            cuts: Default::default(),
            computed: Cell::new(0),
        }
    }
}

impl LookupMemo {
    pub(crate) fn clear(&self) {
        self.done.borrow_mut().clear();
        self.provisional.borrow_mut().clear();
    }

    fn cut_at(&self, cuts: &Cuts) {
        self.cuts.borrow_mut().join(cuts);
    }

    /// Run `f` and return the cuts it made. The enclosing measurement still sees them.
    fn cuts_of<T>(&self, f: impl FnOnce() -> T) -> (T, Cuts) {
        let outer = self.cuts.replace(Cuts::default());
        let out = f();
        let inner = self.cuts.replace(outer);
        self.cut_at(&inner);
        (out, inner)
    }

    /// Drop the provisional answers that lean on guard position `from` or above: those frames are gone.
    fn drop_provisional_from(&self, from: usize) {
        let mut prov = self.provisional.borrow_mut();
        if !prov.is_empty() {
            for by_key in prov.values_mut() {
                by_key.retain(|_, (_, cuts)| cuts.highest().is_some_and(|high| high < from));
            }
            prov.retain(|_, by_key| !by_key.is_empty());
        }
    }

    /// Keep the answers of a component as its `reuse` allows: for good (`Always`, `FromEmptyGuard`), provisional at
    /// its `cuts` (`WhileOpen`), or not at all (`Never`).
    fn keep(
        &self,
        name: &str,
        ns: Ns,
        explicit_only: bool,
        reuse: Reuse,
        cuts: &Cuts,
        answers: impl Iterator<Item = (DefId, Vec<Found>)>,
    ) {
        match reuse {
            Reuse::Always | Reuse::FromEmptyGuard => {
                let cyclic = reuse == Reuse::FromEmptyGuard;
                let mut done = self.done.borrow_mut();
                let by_key = done.entry(name.to_string()).or_default();
                for (module, answer) in answers {
                    by_key.insert((module, ns, explicit_only), (answer, cyclic));
                }
            }
            Reuse::WhileOpen(_) => {
                let mut prov = self.provisional.borrow_mut();
                let by_key = prov.entry(name.to_string()).or_default();
                for (module, answer) in answers {
                    by_key.insert((module, ns, explicit_only), (answer, cuts.clone()));
                }
            }
            Reuse::Open | Reuse::Never => {}
        }
    }

    /// A known answer for the key, or `None` when it must be computed. A key on the guard is a cycle cut: empty.
    fn known(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        explicit_only: bool,
        guard: &Guard,
    ) -> Option<Vec<Found>> {
        let k = (module, ns, explicit_only);
        if let Some((hit, cyclic)) = self.done.borrow().get(name).and_then(|m| m.get(&k)) {
            if !*cyclic || guard.is_empty() {
                return Some(hit.clone());
            }
        }
        let prov = self
            .provisional
            .borrow()
            .get(name)
            .and_then(|m| m.get(&k))
            .cloned();
        if let Some((hit, cuts)) = prov {
            self.cut_at(&cuts);
            return Some(hit);
        }
        let at = guard
            .iter()
            .position(|(m, n, s)| *m == module && *s == ns && n == name)?;
        self.cuts.borrow_mut().add(at);
        Some(Vec::new())
    }
}

/// One module of a glob-component solve (`Collected::solve_globs`).
struct GlobNode {
    module: DefId,
    /// The guard position of this node's key while its component is unanswered.
    slot: usize,
    /// The cuts of its own visit and glob steps; once answered, its component's cuts.
    cuts: Cuts,
    /// Whether a later glob step of the same solve may read this node's answer (`Open` until it is answered).
    reuse: Reuse,
    /// Items and named imports: when any, they shadow every glob and the node has no glob edges.
    direct: Vec<Found>,
    /// What each glob target gives, in `use` order.
    steps: Vec<Step>,
    /// The last glob of an external crate (`use std::*`), the fallback when no glob finds the name in the program.
    external: Option<Vec<String>>,
    low: usize,
    component: usize,
    answer: Vec<Found>,
}

enum Step {
    /// A glob of a module not yet visited by the solve.
    Module(DefId),
    /// A glob of a module in the solve.
    Node(usize),
    /// What a glob gave directly (an enum's variants, an alias's target members, a known or cut answer).
    Found(Vec<Found>),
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
        if let Some(special) = self.special_segment(module, name) {
            return if ns == Ns::Type { special } else { Vec::new() };
        }
        if let Some(known) =
            self.lookup_memo
                .known(module, name, ns, self.explicit_only.get(), guard)
        {
            return known;
        }
        self.solve_globs(module, name, ns, guard)
    }

    /// Answer `name` for `module` and every module its globs reach, one strongly connected component of the glob graph
    /// at a time (Tarjan, iterative), successors first. A module's items and named imports shadow its globs; every
    /// module of a component sees the same glob answer: what the component's globs reach outside it. When that is
    /// empty, each member's fallback (an external glob, then the implicit child re-exports, then the package's own
    /// name) is the component's answer. Each module is computed once per (name, namespace): the work is linear in the
    /// glob graph, where a guard-only walk is once per path through it.
    fn solve_globs(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let memo = &self.lookup_memo;
        let explicit_only = self.explicit_only.get();
        let here = guard.len();
        let outer = memo.cuts.replace(Cuts::default());
        let mut nodes: Vec<GlobNode> = Vec::new();
        let mut index_of: HashMap<DefId, usize> = HashMap::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut components = 0usize;
        // answered nodes whose answer leans on open frames (`Reuse::WhileOpen`): they expire when those frames close
        let mut leaning: Vec<usize> = Vec::new();
        let root = self.glob_node(
            module,
            name,
            ns,
            guard,
            &mut nodes,
            &mut index_of,
            &mut stack,
        );
        let mut dfs: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, next)) = dfs.last() {
            if next < nodes[v].steps.len() {
                dfs.last_mut().expect("dfs top").1 += 1;
                let Step::Module(t) = nodes[v].steps[next] else {
                    continue;
                };
                if let Some(&w) = index_of.get(&t) {
                    // A node of this solve: on the stack, it is the same component (Tarjan); answered, its answer is
                    // read only when its recorded reuse holds for the guard as it stands. A cyclic answer, or one whose
                    // frames have closed, is computed again under this guard, like a memo entry `known` refuses.
                    let reuse = nodes[w].reuse;
                    match reuse {
                        Reuse::Open => {
                            nodes[v].steps[next] = Step::Node(w);
                            nodes[v].low = nodes[v].low.min(w);
                            continue;
                        }
                        Reuse::Always | Reuse::WhileOpen(_) => {
                            nodes[v].steps[next] = Step::Node(w);
                            continue;
                        }
                        Reuse::FromEmptyGuard | Reuse::Never => {}
                    }
                }
                let (known, cuts) = memo.cuts_of(|| memo.known(t, name, ns, explicit_only, guard));
                if let Some(found) = known {
                    nodes[v].cuts.join(&cuts);
                    nodes[v].steps[next] = Step::Found(found);
                } else {
                    let w =
                        self.glob_node(t, name, ns, guard, &mut nodes, &mut index_of, &mut stack);
                    nodes[v].steps[next] = Step::Node(w);
                    dfs.push((w, 0));
                }
                continue;
            }
            dfs.pop();
            if let Some(&(parent, _)) = dfs.last() {
                nodes[parent].low = nodes[parent].low.min(nodes[v].low);
            }
            if nodes[v].low != v {
                continue;
            }
            // `v` roots a component: its members are on the stack above it, every successor component is answered
            let at = stack
                .iter()
                .rposition(|&x| x == v)
                .expect("component root on the stack");
            let mut members = stack.split_off(at);
            members.sort_unstable();
            let id = components;
            components += 1;
            for &m in &members {
                nodes[m].component = id;
            }
            let (answer, mut cuts) =
                memo.cuts_of(|| self.component_answer(&nodes, &members, id, name, ns, guard));
            // The component's cuts: its members' own and those of the answers its globs read. Every one of those
            // answers was valid for the guard when it was read: a tree edge's was computed right there, and a later
            // edge reads only an answer whose reuse held.
            for &m in &members {
                cuts.join(&nodes[m].cuts);
                for step in &nodes[m].steps {
                    if let Step::Node(w) = step {
                        if nodes[*w].component != id {
                            cuts.join(&nodes[*w].cuts);
                        }
                    }
                }
            }
            // Its reuse is decided now, against its own slot: a cut at or above it is at one of its own frames (or a
            // frame of a lookup it made), a cut below it at a frame still open under it.
            let slot = nodes[v].slot;
            let reuse = Reuse::of(&cuts, slot);
            for &m in &members {
                nodes[m].answer = answer.clone();
                nodes[m].cuts = cuts.clone();
                nodes[m].reuse = reuse;
            }
            // The component is answered, and so is every node visited after its root: their keys leave the guard, so
            // a later named import back to one (a sibling's `use crate::b::g`) is no cycle and reads the kept answer
            // instead of a cut. Answers that leaned on those frames expire with them, in the memo and in this solve.
            guard.truncate(slot);
            memo.drop_provisional_from(slot);
            leaning.retain(|&n| {
                let expired = matches!(nodes[n].reuse, Reuse::WhileOpen(high) if high >= slot);
                if expired {
                    nodes[n].reuse = Reuse::Never;
                }
                !expired
            });
            if let Reuse::WhileOpen(_) = reuse {
                leaning.extend(members.iter().copied());
            }
            memo.keep(
                name,
                ns,
                explicit_only,
                reuse,
                &cuts,
                members.iter().map(|&m| (nodes[m].module, answer.clone())),
            );
        }
        guard.truncate(here);
        // answers that leaned on this solve's guard frames are stale now
        memo.drop_provisional_from(here);
        // the caller depends on the guard below this solve only through the root's component
        let below = nodes[root].cuts.below(here);
        *memo.cuts.borrow_mut() = outer;
        memo.cut_at(&below);
        nodes.swap_remove(root).answer
    }

    /// Visit `module` in a glob-component solve: put its key on the guard, find its items and named imports, and,
    /// when there are none, what each of its globs targets.
    #[allow(clippy::too_many_arguments)]
    fn glob_node(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
        nodes: &mut Vec<GlobNode>,
        index_of: &mut HashMap<DefId, usize>,
        stack: &mut Vec<usize>,
    ) -> usize {
        let memo = &self.lookup_memo;
        memo.computed.set(memo.computed.get() + 1);
        let slot = guard.len();
        guard.push((module, name.to_string(), ns));
        let ((direct, steps, external), cuts) = memo.cuts_of(|| {
            let direct = self.lookup_direct(module, name, ns, guard);
            let (steps, external) = if direct.is_empty() {
                self.glob_steps(module, name, ns, guard)
            } else {
                (Vec::new(), None)
            };
            (direct, steps, external)
        });
        let i = nodes.len();
        nodes.push(GlobNode {
            module,
            slot,
            direct,
            steps,
            external,
            cuts,
            reuse: Reuse::Open,
            low: i,
            component: usize::MAX,
            answer: Vec::new(),
        });
        index_of.insert(module, i);
        stack.push(i);
        i
    }

    /// The answer shared by the members of one component (`solve_globs`).
    fn component_answer(
        &self,
        nodes: &[GlobNode],
        members: &[usize],
        id: usize,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
        if let [only] = members {
            if !nodes[*only].direct.is_empty() {
                // items and named imports shadow globs (a node with them has no glob edges, so it is alone)
                return dedupe(nodes[*only].direct.clone());
            }
        }
        let mut found = Vec::new();
        for &m in members {
            for step in &nodes[m].steps {
                match step {
                    Step::Node(w) if nodes[*w].component == id => {}
                    Step::Node(w) => found.extend(nodes[*w].answer.iter().cloned()),
                    Step::Found(f) => found.extend(f.iter().cloned()),
                    Step::Module(_) => {
                        unreachable!("every glob step is visited before its component is answered")
                    }
                }
            }
        }
        if found.is_empty() {
            for &m in members {
                found.extend(self.glob_fallback(
                    nodes[m].module,
                    nodes[m].external.clone(),
                    name,
                    ns,
                    guard,
                ));
            }
        }
        dedupe(found)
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
        if found.is_empty()
            && ns == Ns::Type
            && self.own_name.as_deref() == Some(name)
            && self.crate_root_of(module) == self.root
        {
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
            "super" => self
                .parent_of(module)
                .or((self.script_root && module == self.root).then_some(module)),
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
    pub(super) fn lookup_child_reexports(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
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

    /// What each glob of `module` gives for `name`: a module target is a graph edge (`solve_globs`), an enum or alias
    /// target its member now; also the last external crate glob, for the fallback.
    fn glob_steps(
        &self,
        module: DefId,
        name: &str,
        ns: Ns,
        guard: &mut Guard,
    ) -> (Vec<Step>, Option<Vec<String>>) {
        let mut steps = Vec::new();
        let mut external_glob: Option<Vec<String>> = None;
        for u in &self.modules[&module].uses {
            if u.binding != Binding::Glob {
                continue;
            }
            for target in self.resolve_use_path(module, &u.segments, Ns::Type, guard) {
                match target {
                    Found::Def(d) if self.defs.get(d).kind == DefKind::Module => {
                        steps.push(Step::Module(d))
                    }
                    Found::Def(d) => steps.push(Step::Found(self.member(d, name, ns, guard, 0))),
                    // an external crate does not export the extern prelude's crate roots: `use std::*` binds `fs`, never
                    // `std` itself (else the glob's own head would resolve through it, to `std::std`)
                    Found::External(p) if !EXTERN_ROOTS.contains(&name) => external_glob = Some(p),
                    Found::External(_) => {}
                }
            }
        }
        (steps, external_glob)
    }

    /// Resolve `segs` starting from `module`'s scope; the final segment is looked up in `ns`.
    pub(crate) fn resolve_use_path(
        &self,
        module: DefId,
        segs: &[String],
        ns: Ns,
        guard: &mut Guard,
    ) -> Vec<Found> {
        let Some((first, rest)) = segs.split_first() else {
            return Vec::new();
        };
        let first_ns = if rest.is_empty() { ns } else { Ns::Type };
        let mut cur = self.lookup_in_module(module, first, first_ns, guard);
        if cur.is_empty() && module != self.root {
            cur = self.lookup_in_module(self.root, first, first_ns, guard);
        }
        if cur.is_empty() {
            return vec![Found::External(segs.to_vec())];
        }
        for (i, seg) in rest.iter().enumerate() {
            let is_last = i + 1 == rest.len();
            let seg_ns = if is_last { ns } else { Ns::Type };
            let was_root = cur.contains(&Found::Def(self.root));
            cur = self.step(cur, seg, seg_ns, guard);
            if cur.is_empty() && (!is_last || was_root) {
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
                for t in self.resolve_use_path(d.module, &segs, Ns::Type, guard) {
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
    use crate::resolve::{resolve_program, ParsedFile, Reason, Res};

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

    // Must-fail: keep a component cut at an open ancestor (the root, still on the guard when a's `use crate::g` looks
    // `g` up there) and a's cut answer `crate::g` is kept for good, so `g` from a no longer finds b's `g`.
    #[test]
    fn a_named_import_cycle_through_the_root_answers_the_same_when_the_root_is_looked_up_first() {
        // From the root, a's import of `crate::g` is the cycle back to the root: cut, it names the outside path, as
        // the guard walk does. From a, the root is not open, so the import reaches b's `g` through the root's glob.
        let (root, a) = named_import_cycle_answers(true);
        assert_eq!(
            root,
            ["b::g", "crate::g"],
            "`g` from the root, looked up first"
        );
        assert_eq!(a, ["b::g"], "`g` from a, after the root");
    }

    // Must-fail: read a's answer (computed with a at the bottom of the guard, its cycle through the root closed at a)
    // inside the root's solve, and the root loses the cut view of a that a fresh root lookup has.
    #[test]
    fn a_named_import_cycle_through_the_root_answers_the_same_when_the_module_is_looked_up_first() {
        let (root, a) = named_import_cycle_answers(false);
        assert_eq!(root, ["b::g", "crate::g"], "`g` from the root, after a");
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

    // Must-fail (at d6119c0, the `Step::Node` arm of `solve_globs` read an answered node and folded its floor, a guard
    // position whose frame had closed): from t, d is answered first, cut at its own frame while k's nested solve
    // stood on it, and filed cyclic `[f::g]`. s then visits k, whose glob of d read that answer and folded d's stale
    // floor 2 against k's own slot 2: k was filed for good as `[f::g]`, where a fresh lookup of k cuts d's import at
    // k and finds `[e::g, f::g]`. A cyclic answer is valid only for the guard it was computed under, so k must compute
    // d again.
    #[test]
    fn a_cyclic_answer_from_earlier_in_a_solve_is_computed_again_by_a_module_on_its_cycle() {
        let rp = resolve_program(&named_import_cycle_behind_globs());
        let c = &rp.collected;
        let k = c.defs.find_one("k").expect("k");
        let k_fresh = ["e::g", "f::g"];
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
            assert_eq!(last, k_fresh, "`g` from k, lookup order: {label}");
        }
        c.lookup_memo.clear();
        assert_eq!(
            paths(c, &c.lookup(c.root, "g", Ns::Value)),
            ["e::g", "f::g"],
            "`g` from t"
        );
    }

    // Must-fail as above: with the stale floor fold, t's solve files k and s as `[f::g]` for good, so in every order
    // k and s answer `[f::g]` once t has been looked up (at the latest on the repeated pass), not `[e::g, f::g]`.
    #[test]
    fn a_named_import_cycle_behind_globs_answers_every_module_the_same_in_every_lookup_order() {
        let rp = resolve_program(&named_import_cycle_behind_globs());
        let c = &rp.collected;
        let mods = behind_globs_modules(c);
        // each module looked up alone, from an empty memo: what the guard walk answers
        let fresh: Vec<Vec<String>> = mods
            .iter()
            .map(|&(_, m)| {
                c.lookup_memo.clear();
                paths(c, &c.lookup(m, "g", Ns::Value))
            })
            .collect();
        let at = |name: &str| mods.iter().position(|(m, _)| *m == name).expect("module");
        assert_eq!(fresh[at("k")], ["e::g", "f::g"], "`g` from k alone");
        assert_eq!(fresh[at("s")], ["e::g", "f::g"], "`g` from s alone");
        assert_eq!(fresh[at("d")], ["f::g"], "`g` from d alone");
        assert_eq!(fresh[at("n")], ["f::g"], "`g` from n alone");
        assert_eq!(fresh[at("t")], ["e::g", "f::g"], "`g` from t alone");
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
