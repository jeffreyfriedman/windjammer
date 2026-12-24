//! Scope lookup: items, imports (explicit, aliased, glob, re-exported) and `crate`/`self`/`super`.
//!
//! Lookup is lazy and cycle-guarded; it never consults methods (those live in impls).

use super::collect::{base_type_name, Collected};
use super::def::{Def, DefId, DefKind};
use super::lookup_walk::{same_start, Walk};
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

const MAX_ALIAS_DEPTH: u8 = 8;

/// The crate roots of the extern prelude: in scope everywhere, and members of no external module.
pub(super) const EXTERN_ROOTS: &[&str] = &["std", "core", "alloc"];

pub(super) fn accepts(def: &Def, ns: Ns) -> bool {
    match ns {
        Ns::Type => def.in_type_ns(),
        Ns::Value => def.in_value_ns(),
    }
}

/// Each thing found once. A definition of the program wins over a name that may come from outside of it.
pub(super) fn distinct(v: Vec<Found>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::with_capacity(v.len());
    for f in v {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    if out.iter().any(|f| matches!(f, Found::Def(_))) {
        out.retain(|f| matches!(f, Found::Def(_)));
    }
    out
}

impl<'a> Collected<'a> {
    /// Look `name` up in `module`'s scope (items, imports, globs).
    pub fn lookup(&self, module: DefId, name: &str, ns: Ns) -> Vec<Found> {
        self.lookup_in_module(module, name, ns, &mut Walk::new())
    }

    /// Resolve a (possibly qualified) type path as written in `module`.
    pub fn resolve_type_path(&self, module: DefId, segs: &[String]) -> Vec<Found> {
        self.resolve_use_path(module, segs, Ns::Type, &mut Walk::new())
    }

    pub fn parent_of(&self, module: DefId) -> Option<DefId> {
        self.modules.get(&module).and_then(|m| m.parent)
    }

    /// What `name` means in `module`: its items and imports, else its globs, else (ADR-0040) its children's items.
    pub(super) fn lookup_scope(&self, module: DefId, name: &str, ns: Ns, walk: &mut Walk) -> Vec<Found> {
        let mut found = self.lookup_direct(module, name, ns, walk);
        if found.is_empty() {
            found = self.lookup_globs(module, name, ns, walk);
        }
        if found.is_empty() && !self.explicit_only.get() {
            found = self.lookup_child_reexports(module, name, ns);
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

    fn lookup_direct(&self, module: DefId, name: &str, ns: Ns, walk: &mut Walk) -> Vec<Found> {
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
                out.extend(self.resolve_use_path(module, &u.segments, ns, walk));
            }
        }
        out
    }

    /// The lenient rule ADR-0040 retires: a module re-exports the public items of its child modules (`pub mod http`
    /// makes `crate::adapters::serve` the same function as `crate::adapters::http::serve`). The generated Rust module
    /// still declares `pub use self::child::*` for every child, so resolution stays lenient and `reexports.rs`
    /// reports (WJ0194) every use that depends on it; with `explicit_only` set this lookup is skipped.
    pub(super) fn lookup_child_reexports(&self, module: DefId, name: &str, ns: Ns) -> Vec<Found> {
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
        out
    }

    fn lookup_globs(&self, module: DefId, name: &str, ns: Ns, walk: &mut Walk) -> Vec<Found> {
        let mut out = Vec::new();
        let mut external_glob: Option<Vec<String>> = None;
        for u in &self.modules[&module].uses {
            if u.binding != Binding::Glob {
                continue;
            }
            for target in self.resolve_use_path(module, &u.segments, Ns::Type, walk) {
                match target {
                    Found::Def(d) => out.extend(self.member(d, name, ns, walk, 0)),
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
        walk: &mut Walk,
    ) -> Vec<Found> {
        let Some((first, rest)) = segs.split_first() else {
            return Vec::new();
        };
        let first_ns = if rest.is_empty() { ns } else { Ns::Type };
        let (mut cur, in_cycle) = walk.watch(|w| self.lookup_in_module(module, first, first_ns, w));
        if in_cycle
            && !cur.is_empty()
            && !self.root_gives_the_same(&cur, module, first, first_ns, walk)
        {
            walk.leans_on_itself();
        }
        if cur.is_empty() && module != self.root {
            let (at_root, in_cycle) =
                walk.watch(|w| self.lookup_in_module(self.root, first, first_ns, w));
            if in_cycle && !at_root.is_empty() {
                walk.leans_on_itself();
            }
            cur = at_root;
        }
        if cur.is_empty() {
            return vec![Found::External(segs.to_vec())];
        }
        for (i, seg) in rest.iter().enumerate() {
            let is_last = i + 1 == rest.len();
            let seg_ns = if is_last { ns } else { Ns::Type };
            let was_root = cur.contains(&Found::Def(self.root));
            let (next, in_cycle) = walk.watch(|w| self.step(cur, seg, seg_ns, w));
            cur = next;
            if cur.is_empty() && (!is_last || was_root) {
                if in_cycle {
                    walk.leans_on_itself();
                }
                // A module (file) we were not given: outside the program, not a typo.
                return vec![Found::External(segs[..=i + 1].to_vec())];
            }
        }
        cur
    }

    /// Would a path that starts at `cur` in `module` start at the same thing when `module` itself has no answer yet? It
    /// then starts from the root, and the root must have its answer without the cycle.
    fn root_gives_the_same(
        &self,
        cur: &[Found],
        module: DefId,
        first: &str,
        ns: Ns,
        walk: &mut Walk,
    ) -> bool {
        if module == self.root {
            return false;
        }
        let (at_root, in_cycle) = walk.watch(|w| self.lookup_in_module(self.root, first, ns, w));
        !in_cycle && same_start(cur, &at_root)
    }

    fn step(&self, cur: Vec<Found>, seg: &str, ns: Ns, walk: &mut Walk) -> Vec<Found> {
        let mut next = Vec::new();
        for f in cur {
            match f {
                Found::Def(d) => {
                    let (found, in_cycle) = walk.watch(|w| self.member(d, seg, ns, w, 0));
                    if in_cycle && !found.is_empty() {
                        walk.leans_on_itself();
                    }
                    next.extend(found);
                }
                Found::External(mut p) => {
                    p.push(seg.to_string());
                    next.push(Found::External(p));
                }
            }
        }
        distinct(next)
    }

    /// Named member of a module (scope lookup), enum (variant) or type alias (target's members).
    pub(crate) fn member(
        &self,
        def: DefId,
        name: &str,
        ns: Ns,
        walk: &mut Walk,
        depth: u8,
    ) -> Vec<Found> {
        let d = self.defs.get(def);
        match d.kind {
            DefKind::Module => self.lookup_in_module(def, name, ns, walk),
            DefKind::Enum if ns == Ns::Value => self.variant_named(def, name),
            DefKind::TypeAlias if depth < MAX_ALIAS_DEPTH => {
                // the target's members; an alias of a type outside the program (`type F = std::fs::File`) has the
                // members of that path (`F::open` is `std::fs::File::open`)
                let Some(target) = d.alias_target.as_ref() else {
                    return Vec::new();
                };
                let segs: Vec<String> = target.split("::").map(str::to_string).collect();
                let mut out = Vec::new();
                for t in self.resolve_use_path(d.module, &segs, Ns::Type, walk) {
                    match t {
                        Found::Def(t) => out.extend(self.member(t, name, ns, walk, depth + 1)),
                        Found::External(mut p) => {
                            p.push(name.to_string());
                            out.push(Found::External(p));
                        }
                    }
                }
                distinct(out)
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
        self.resolve_use_path(module, segs, Ns::Value, &mut Walk::new())
    }
}
