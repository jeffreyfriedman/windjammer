//! Scope lookup: items, imports (explicit, aliased, glob, re-exported) and `crate`/`self`/`super`.
//!
//! Lookup is lazy and cycle-guarded; it never consults methods (those live in impls).

use super::collect::{base_type_name, Collected};
use super::def::{Def, DefId, DefKind};
use super::uses::Binding;
use std::collections::HashSet;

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

const MAX_ALIAS_DEPTH: u8 = 8;

/// The crate roots of the extern prelude: in scope everywhere, and members of no external module.
pub(super) const EXTERN_ROOTS: &[&str] = &["std", "core", "alloc"];

/// A glob of an external crate (`use krate::module::*`, `glob` its path) never supplies the head of an extern crate
/// path: not a crate the program declares (`crates`, [`Collected::declared_crates`]: `std`, `core`, `alloc`, every
/// dependency and the program's own library name), and not the glob's own head (`krate`, declared or not).
/// `use std::*` binds `fs`, never `std` itself, and `use a::m::*` makes neither `a` nor `b` a member of `m` (a
/// same-named item there is E0659 in Rust). Decided by declaration, never by what the crate holds: the one rule for
/// `lookup_globs` and `Meanings`.
pub(super) fn glob_withholds(glob: &[String], name: &str, crates: &HashSet<String>) -> bool {
    crates.contains(name) || glob.first().map(String::as_str) == Some(name)
}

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
        if guard.contains(&key) {
            return Vec::new();
        }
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
        dedupe(found)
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
                    Found::External(p) if !glob_withholds(&p, name, &self.declared_crates) => external_glob = Some(p),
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
    /// Add crate names to [`Self::declared_crates`] (`-` spelled `_` already, as the manifest's crate names are).
    pub fn declare_crates<S: Into<String>>(&mut self, names: impl IntoIterator<Item = S>) {
        self.declared_crates.extend(names.into_iter().map(Into::into));
    }

    /// Resolve a qualified path whose last segment is in the value namespace.
    pub fn lookup_path_value(&self, module: DefId, segs: &[String]) -> Vec<Found> {
        self.resolve_use_path(module, segs, Ns::Value, &mut Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::Found;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::resolve::{resolve_program_script, ParsedFile, ResolvedProgram};

    /// The program of `(module, text)` files, resolved with `extern_crates` declared (not mounted) and `own` its
    /// library name.
    fn program(files: &[(&str, &str)], extern_crates: &[&str], own: Option<&str>) -> ResolvedProgram<'static> {
        let parsed: Vec<ParsedFile<'static>> = files
            .iter()
            .map(|(module, text)| {
                let parser = Box::leak(Box::new(Parser::new(Lexer::new(text).tokenize_with_locations())));
                let program = Box::leak(Box::new(parser.parse().expect("parse")));
                ParsedFile::new(split(module), format!("{module}.wj").into(), program)
            })
            .collect();
        let extern_crates: Vec<String> = extern_crates.iter().map(|c| c.to_string()).collect();
        resolve_program_script(&parsed, &[], &extern_crates, own, false)
    }

    fn split(path: &str) -> Vec<String> {
        path.split("::").filter(|s| !s.is_empty()).map(str::to_string).collect()
    }

    /// What `path`, a value written at the program root, resolves to through `Collected` (`lookup_globs` for its head):
    /// `def <path>` for the program's definitions, the full path for one outside of it.
    fn at(rp: &ResolvedProgram<'_>, path: &str) -> Vec<String> {
        let c = &rp.collected;
        let found = c.lookup_path_value(c.root, &split(path));
        found
            .iter()
            .map(|f| match f {
                Found::Def(d) => format!("def {}", c.defs.get(*d).path),
                Found::External(p) => p.join("::"),
            })
            .collect()
    }

    /// The glob's own head is not supplied by the glob, declared or not: the reported doubled path
    /// `windjammer_runtime::test::windjammer_runtime::test::..`.
    // Must-fail: drop the own-head clause of `glob_withholds` and the head becomes
    // `windjammer_runtime::test::windjammer_runtime`.
    #[test]
    fn an_external_glob_does_not_supply_its_own_head() {
        let rp = program(&[("", "use windjammer_runtime::test::*\n")], &[], None);
        assert_eq!(at(&rp, "windjammer_runtime::test::assert_eq"), ["windjammer_runtime::test::assert_eq"]);
        assert_eq!(at(&rp, "assert_eq"), ["windjammer_runtime::test::assert_eq"]);
    }

    /// Another declared crate is not a member of a crate module's glob: `b::f` under `use a::m::*` is `b::f`.
    // Must-fail: leave the declared set out of `glob_withholds` and this is `a::m::b::f`.
    #[test]
    fn an_external_glob_does_not_supply_another_declared_crate() {
        let rp = program(&[("", "use a::m::*\n")], &["a", "b"], None);
        assert_eq!(at(&rp, "b::f"), ["b::f"]);
        assert_eq!(at(&rp, "g"), ["a::m::g"]);
    }

    /// A Rust-crate dependency the manifest declares (not mounted as sources) beside a runtime glob.
    // Must-fail: leave the interpreter's Rust crates out of `declared_crates` and this is
    // `windjammer_runtime::test::serde_json::from_str`.
    #[test]
    fn a_dependency_head_is_not_supplied_by_a_runtime_glob() {
        let rp = program(&[("", "use windjammer_runtime::test::*\n")], &["serde_json"], None);
        assert_eq!(at(&rp, "serde_json::from_str"), ["serde_json::from_str"]);
        assert_eq!(at(&rp, "serde_json::value::Value"), ["serde_json::value::Value"]);
    }

    /// The package's own library name under an external glob still names the program root.
    // Must-fail: leave `own_name` out of `declared_crates` and this is `helper::m::app::f`.
    #[test]
    fn the_own_library_name_is_not_supplied_by_an_external_glob() {
        let rp = program(&[("", "use helper::m::*\npub fn f() -> int { 1 }\n")], &[], Some("app"));
        assert_eq!(at(&rp, "app::f"), ["def f"]);
    }

    /// The extern prelude's roots are declared crates too: `std::fs::read` under a crate's glob is std's.
    #[test]
    fn std_is_not_supplied_by_an_external_glob() {
        let rp = program(&[("", "use helper::m::*\n")], &[], None);
        assert_eq!(at(&rp, "std::fs::read"), ["std::fs::read"]);
        assert_eq!(at(&rp, "core::mem::swap"), ["core::mem::swap"]);
    }

    /// A glob of a module of the program still supplies its names, a module named like a declared crate included.
    #[test]
    fn a_local_glob_still_resolves_its_names() {
        let own = "pub fn f() -> int { 1 }\npub mod b {\n    pub fn g() -> int { 1 }\n}\n";
        let rp = program(&[("", "mod own\nuse own::*\n"), ("own", own)], &["b"], None);
        assert_eq!(at(&rp, "f"), ["def own::f"]);
        assert_eq!(at(&rp, "b::g"), ["def own::b::g"]);
    }
}
