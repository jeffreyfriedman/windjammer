//! Scope lookup: items, imports (explicit, aliased, glob, re-exported) and `crate`/`self`/`super`.
//!
//! Lookup is lazy and cycle-guarded; it never consults methods (those live in impls).

use super::collect::{base_type_name, Collected};
use super::def::{Def, DefId, DefKind};
use super::uses::Binding;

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

/// The memo of `lookup_in_module` (docs/design/resolve-lookup-memo.md). `cut_floor` is the lowest guard position a cycle
/// cut hit while the current lookup ran: an answer is context free, and kept, when no cut reached below its own position.
pub(crate) struct LookupMemo {
    done: std::cell::RefCell<std::collections::HashMap<(DefId, String, Ns, bool), Vec<Found>>>,
    cut_floor: std::cell::Cell<usize>,
    /// Lookups computed (not answered from the memo): the bound the must-fail test pins.
    pub(crate) computed: std::cell::Cell<u64>,
}

impl Default for LookupMemo {
    fn default() -> Self {
        LookupMemo {
            done: Default::default(),
            cut_floor: std::cell::Cell::new(usize::MAX),
            computed: std::cell::Cell::new(0),
        }
    }
}

impl LookupMemo {
    pub(crate) fn clear(&self) {
        self.done.borrow_mut().clear();
    }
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

    pub(super) fn lookup_in_module(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        if let Some(special) = self.special_segment(module, name) {
            return if ns == Ns::Type { special } else { Vec::new() };
        }
        let key = (module, name.to_string(), ns);
        let memo_key = (module, name.to_string(), ns, self.explicit_only.get());
        if let Some(hit) = self.lookup_memo.done.borrow().get(&memo_key) {
            return hit.clone();
        }
        if let Some(at) = guard.iter().position(|k| *k == key) {
            // a cycle cut: what is found below depends on where the walk started, unless this key is inside it
            let m = &self.lookup_memo;
            m.cut_floor.set(m.cut_floor.get().min(at));
            return Vec::new();
        }
        let here = guard.len();
        let outer_floor = self.lookup_memo.cut_floor.replace(usize::MAX);
        self.lookup_memo
            .computed
            .set(self.lookup_memo.computed.get() + 1);
        guard.push(key);
        let mut found = self.lookup_direct(module, name, ns, guard);
        if found.is_empty() {
            found = self.lookup_globs(module, name, ns, guard);
        }
        if found.is_empty() && !self.explicit_only.get() {
            found = self.lookup_child_reexports(module, name, ns, guard);
        }
        if found.is_empty() && ns == Ns::Type && self.own_name.as_deref() == Some(name) && self.crate_root_of(module) == self.root {
            // the package's own library name (`use app::money::cents` in a test of `app`), as the compiled test
            // crate sees it: the program root; a module or import of that name above wins, as in Rust
            found = vec![Found::Def(self.root)];
        }
        guard.pop();
        let found = dedupe(found);
        let m = &self.lookup_memo;
        let floor = m.cut_floor.get();
        if floor >= here {
            // every cut inside was on this key or below it: the answer is the same from any caller
            m.done.borrow_mut().insert(memo_key, found.clone());
            m.cut_floor.set(outer_floor);
        } else {
            m.cut_floor.set(outer_floor.min(floor));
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

    fn lookup_globs(&self, module: DefId, name: &str, ns: Ns, guard: &mut Guard) -> Vec<Found> {
        let mut out = Vec::new();
        let mut external_glob: Option<Vec<String>> = None;
        for u in &self.modules[&module].uses {
            if u.binding != Binding::Glob {
                continue;
            }
            for target in self.resolve_use_path(module, &u.segments, Ns::Type, guard) {
                match target {
                    Found::Def(d) => out.extend(self.member(d, name, ns, guard, 0)),
                    // an external crate does not export the extern prelude's crate roots: `use std::*` binds `fs`, never
                    // `std` itself (else the glob's own head would resolve through it, to `std::std`)
                    Found::External(p) if !EXTERN_ROOTS.contains(&name) => external_glob = Some(p),
                    Found::External(_) => {}
                }
            }
        }
        if out.is_empty() {
            if let Some(mut p) = external_glob {
                p.push(name.to_string());
                out.push(Found::External(p));
            }
        }
        out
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
    use crate::resolve::{resolve_program, ParsedFile};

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

    // Must-fail: stop keeping answers (the `done.insert` in `lookup_in_module`) and the count below grows with the
    // number of paths through the ring, past the bound, while the name is still found.
    #[test]
    fn a_ring_of_glob_imports_is_resolved_in_work_bounded_by_its_size() {
        let n = 7;
        let rp = resolve_program(&ring(n));
        let work = rp.collected.lookup_memo.computed.get();
        let bound = (40 * n * n) as u64;
        assert!(
            work <= bound,
            "{work} lookups computed for a ring of {n} globbing modules (bound {bound})"
        );
        let last = format!("m{}", n - 1);
        assert!(
            rp.collected.lookup(rp.collected.root, "only_in_last", Ns::Value).iter().any(|f| matches!(f, Found::Def(d) if rp.collected.defs.get(*d).path.ends_with(&format!("{last}::only_in_last")))),
            "the name must still resolve through the globs"
        );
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
}
