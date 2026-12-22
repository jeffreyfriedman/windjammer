//! Types are keyed by name inside the interpreter. When two modules declare a struct, enum or trait with the same name
//! (`a::P` and `b::P`), the declaration outside the program root is keyed by its module path (`b::P`), and every
//! written type name (`P`, `b::P`, an imported or renamed `P`) resolves to its key through the module scope.
//! Structs, enums and traits share one namespace, as in Rust's type namespace.
//! A program with no duplicate names pays one empty-set check; its keys are the plain names, as before.

use super::engine::{Import, Interpreter};
use crate::parser::Item;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

/// State a type key is computed from. Any mutable access counts as a change, so no writer (a `use`, a lazily loaded module,
/// a REPL input, a hot reload) has to remember to invalidate [`TypeKeyMemo`].
#[derive(Default)]
pub(crate) struct Tracked<T> {
    value: T,
    version: u64,
}

impl<T> Deref for Tracked<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        self.version += 1;
        &mut self.value
    }
}

type ModuleKeys = HashMap<Box<str>, Option<Rc<str>>, std::hash::BuildHasherDefault<super::fasthash::AddrHasher>>;

/// The key of every `(module, written name)` asked for since the tracked state last changed. `None`: the key is the written text.
#[derive(Default)]
pub(crate) struct TypeKeyMemo {
    by_module: RefCell<Vec<ModuleKeys>>,
    /// The state the entries were computed from (`Interpreter::type_key_state`).
    state: Cell<u64>,
    /// Keys worked out rather than remembered (a test bounds it).
    builds: Cell<u64>,
}

/// What a written type name denotes: the text itself, or a key that differs from it.
pub(crate) enum TypeKey<'a> {
    Written(&'a str),
    Key(Rc<str>),
}

impl Deref for TypeKey<'_> {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        match self {
            TypeKey::Written(s) => s,
            TypeKey::Key(k) => k,
        }
    }
}

/// Where a written type name leads through a module's scope ([`Interpreter::type_home`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TypeHome {
    /// A type of the program, or a name no `use` binds: looked up by its key.
    Program,
    /// A type of the standard library, by its path (`std::json::Value`; `Registry::std_type` knows the type).
    Std(String),
    /// The module path in front of the name reaches no module.
    Unknown,
}

/// The name a type prints as: the last segment of its key.
pub(crate) fn display_type_name(key: &str) -> &str {
    key.rsplit("::").next().unwrap_or(key)
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}::{name}")
    }
}

/// Struct, enum and trait names declared in more than one module among `files` (`(module path, items)`), and the key
/// of every declaration of such a name.
pub(crate) fn duplicate_declarations(files: &[(String, &[Item<'_>])]) -> (HashSet<String>, HashSet<String>) {
    fn walk(path: &str, items: &[Item<'_>], seen: &mut HashMap<String, HashSet<String>>) {
        for it in items {
            match it {
                Item::Struct { decl, .. } => {
                    seen.entry(decl.name.clone()).or_default().insert(path.to_string());
                }
                Item::Enum { decl, .. } => {
                    seen.entry(decl.name.clone()).or_default().insert(path.to_string());
                }
                Item::Trait { decl, .. } => {
                    seen.entry(decl.name.clone()).or_default().insert(path.to_string());
                }
                Item::Mod { name, items, .. } => walk(&join(path, name), items, seen),
                _ => {}
            }
        }
    }
    let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
    for (path, items) in files {
        walk(path, items, &mut seen);
    }
    let mut names = HashSet::new();
    let mut decls = HashSet::new();
    for (name, paths) in seen {
        if paths.len() > 1 {
            decls.extend(paths.iter().map(|p| join(p, &name)));
            names.insert(name);
        }
    }
    (names, decls)
}

impl Interpreter {
    /// Record the duplicate declarations of the program about to be registered.
    pub(crate) fn note_duplicate_types(&mut self, files: &[(String, &[Item<'_>])]) {
        let (names, decls) = duplicate_declarations(files);
        self.dup_types.extend(names);
        self.dup_decls.extend(decls);
    }

    /// `a::b` for module `m` (empty for the program root).
    pub(crate) fn module_path_string(&self, mut m: usize) -> String {
        let mut parts = Vec::new();
        while let Some(p) = self.modules[m].parent {
            parts.push(self.modules[m].name.clone());
            m = p;
        }
        parts.reverse();
        parts.join("::")
    }

    /// The key under which module `module` declares struct, enum or trait `name`.
    pub(crate) fn declared_type_key(&self, module: usize, name: &str) -> String {
        if self.dup_types.is_empty() || !self.dup_types.contains(name) {
            return name.to_string();
        }
        join(&self.module_path_string(module), name)
    }

    /// Where the type name `written` (`State`, `state_model::State`, `json::Value`) leads from `module`, whose scope is the
    /// one it was written in: through a child, an imported module or item, `crate`/`self`/`super`, or a dependency crate.
    pub(crate) fn type_home(&self, module: usize, written: &str) -> TypeHome {
        self.type_home_in(module, &written.split("::").collect::<Vec<_>>(), 0)
    }

    fn type_home_in(&self, module: usize, segs: &[&str], depth: usize) -> TypeHome {
        if depth > 8 {
            return TypeHome::Unknown;
        }
        let mut m = module;
        for (i, seg) in segs.iter().enumerate() {
            let rest = &segs[i + 1..];
            let is_prefix = !rest.is_empty();
            m = match *seg {
                "std" if is_prefix => return TypeHome::Std(segs[i..].join("::")),
                "crate" => self.crate_root_module(m),
                "self" => m,
                "super" => self.modules[m].parent.unwrap_or(0),
                s => match (
                    self.modules[m].children.get(s),
                    self.modules[m].imports.get(s),
                ) {
                    (Some(&c), _) if is_prefix => c,
                    (_, Some(Import::Module(c) | Import::Both(c, _, _))) if is_prefix => *c,
                    (_, Some(Import::Item(m2, name) | Import::Both(_, m2, name)))
                        if !(*m2 == m && name == s) =>
                    {
                        let path: Vec<&str> =
                            name.split("::").chain(rest.iter().copied()).collect();
                        return self.type_home_in(*m2, &path, depth + 1);
                    }
                    (_, Some(Import::Std(p))) if p.starts_with("std::") => {
                        return TypeHome::Std(
                            rest.iter().fold(p.clone(), |path, r| join(&path, r)),
                        );
                    }
                    _ => {
                        if let Some(path) = self.std_glob_type(m, s).filter(|_| !is_prefix) {
                            return TypeHome::Std(path);
                        }
                        match (self.modules[m].fallback, self.modules[0].children.get(s)) {
                            // a function-body `use`: what it does not bind is the enclosing module's
                            (Some(fb), _) => return self.type_home_in(fb, &segs[i..], depth + 1),
                            (None, Some(&c)) if is_prefix => c,
                            _ if is_prefix => return TypeHome::Unknown,
                            _ => return TypeHome::Program,
                        }
                    }
                },
            };
        }
        TypeHome::Program
    }

    /// The std type a `use std::json::*` in module `m` brings in as `name`, unless `m` declares a `name` itself. The module
    /// of a function-body `use` starts with a copy of the enclosing module's globs, which that module answers for.
    fn std_glob_type(&self, m: usize, name: &str) -> Option<String> {
        let inherited = self.modules[m]
            .fallback
            .map_or(0, |fb| self.modules[fb].std_globs.len());
        let globs = self.modules[m]
            .std_globs
            .get(inherited..)
            .unwrap_or_default();
        if globs.is_empty() {
            return None;
        }
        let key = self.type_key(m, name);
        if self
            .structs
            .get(&*key)
            .map(|d| d.module)
            .or_else(|| self.enums.get(&*key).map(|d| d.module))
            == Some(m)
        {
            return None;
        }
        globs
            .iter()
            .map(|g| join(g, name))
            .find(|p| self.builtins.std_type(p).is_some())
    }

    /// The key of the type that `written` (`P`, `b::P`, `crate::b::P`, an alias bound by `use`) denotes in `module`.
    pub(crate) fn type_key<'a>(&self, module: usize, written: &'a str) -> TypeKey<'a> {
        if self.dup_types.is_empty() {
            return TypeKey::Written(written);
        }
        self.scoped_key(module, written)
    }

    /// The key of the declaration `written` names through `module`'s scope (`use`, `as`, qualified paths), worked out
    /// once per `(module, written)` and remembered.
    fn scoped_key<'a>(&self, module: usize, written: &'a str) -> TypeKey<'a> {
        let memo = &self.type_key_memo;
        let mut by_module = memo.by_module.borrow_mut();
        let state = self.type_key_state();
        if memo.state.replace(state) != state {
            by_module.clear();
        }
        if by_module.len() <= module {
            by_module.resize_with(module + 1, ModuleKeys::default);
        }
        let keys = &mut by_module[module];
        let key = match keys.get(written) {
            Some(k) => k.clone(),
            None => {
                memo.builds.set(memo.builds.get() + 1);
                let k = self.build_type_key(module, written);
                let k = (k != written).then(|| Rc::from(k));
                keys.insert(written.into(), k.clone());
                k
            }
        };
        key.map_or(TypeKey::Written(written), TypeKey::Key)
    }

    /// Changes whenever something [`Self::build_type_key`] reads may have changed (each version only grows, so equal sums
    /// mean equal versions).
    fn type_key_state(&self) -> u64 {
        self.modules.version + self.dup_types.version + self.dup_decls.version + self.dep_crates.version
    }

    /// How many type keys this interpreter has worked out (the rest were remembered).
    pub fn type_key_builds(&self) -> u64 {
        self.type_key_memo.builds.get()
    }

    fn build_type_key(&self, module: usize, written: &str) -> String {
        let segs: Vec<&str> = written.split("::").collect();
        let Some((last, prefix)) = segs.split_last() else { return written.to_string() };
        let mut m = module;
        for seg in prefix {
            m = match *seg {
                "crate" => self.crate_root_module(m),
                "self" => m,
                "super" => self.modules[m].parent.unwrap_or(0),
                s => match self.modules[m].children.get(s) {
                    Some(&c) => c,
                    None => match self.modules[m].imports.get(s) {
                        Some(Import::Module(c)) | Some(Import::Both(c, _, _)) => *c,
                        _ => return (*last).to_string(),
                    },
                },
            };
        }
        self.type_key_in(m, last, 0)
    }

    fn type_key_in(&self, m: usize, name: &str, depth: usize) -> String {
        let own = join(&self.module_path_string(m), name);
        if self.dup_decls.contains(&own) {
            return own;
        }
        if depth < 8 {
            match self.modules[m].imports.get(name) {
                Some(Import::Item(m2, orig)) | Some(Import::Both(_, m2, orig)) if !(*m2 == m && orig == name) => {
                    return self.type_key_in(*m2, orig, depth + 1);
                }
                _ => {}
            }
            if let Some(fb) = self.modules[m].fallback {
                return self.type_key_in(fb, name, depth + 1);
            }
        }
        name.to_string()
    }

    /// The key of the trait that `written` (`Port`, `ports::Port`, `std::fmt::Display`, a renamed import) names in
    /// `module`, always through the module scope, whether or not any type name is declared twice: a renamed import
    /// (`use a::Show as S`) keys as the declaration it names (`Show`, or `a::Show` when another module declares a
    /// `Show` too), and a path to a trait outside the program (`fmt::Display`) keys as its last segment.
    pub(crate) fn trait_key(&self, module: usize, written: &str) -> String {
        let written = written.split('<').next().unwrap_or(written).trim();
        self.scoped_key(module, written).to_string()
    }

    /// Does the type name written in a pattern or path denote type `key`?
    pub(crate) fn written_type_is(&self, written: &str, key: &str) -> bool {
        if self.dup_types.is_empty() {
            return display_type_name(written) == key;
        }
        *self.type_key(self.scope.module, written) == *key
    }
}
