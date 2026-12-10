//! Types are keyed by name inside the interpreter. When two modules declare a struct, enum or trait with the same name
//! (`a::P` and `b::P`), the declaration outside the program root is keyed by its module path (`b::P`), and every
//! written type name (`P`, `b::P`, an imported or renamed `P`) resolves to its key through the module scope.
//! A program with no duplicate names pays one empty-set check; its keys are the plain names, as before.

use super::engine::{FuncDef, Import, Interpreter};
use super::error::{ErrorKind, RuntimeError};
use super::value::Value;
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

    /// The key under which module `module` declares struct/enum `name`.
    pub(crate) fn declared_type_key(&self, module: usize, name: &str) -> String {
        if self.dup_types.is_empty() || !self.dup_types.contains(name) {
            return name.to_string();
        }
        join(&self.module_path_string(module), name)
    }

    /// Does the module path in front of the type name `written` (`state_model` in `state_model::State`) name a module from
    /// `module` (a child, an imported module, `crate`/`self`/`super`, or a dependency crate)? A bare name has no prefix: `true`.
    pub(crate) fn module_prefix_resolves(&self, module: usize, written: &str) -> bool {
        if !written.contains("::") {
            return true;
        }
        let segs: Vec<&str> = written.split("::").collect();
        let Some((_, prefix)) = segs.split_last() else { return true };
        let mut m = module;
        for seg in prefix {
            m = match *seg {
                "crate" => self.crate_root_module(m),
                "self" => m,
                "super" => self.modules[m].parent.unwrap_or(0),
                "std" => return true,
                s => match self.modules[m].children.get(s).copied().or_else(|| match self.modules[m].imports.get(s) {
                    Some(Import::Module(c)) | Some(Import::Both(c, _, _)) => Some(*c),
                    _ => None,
                }) {
                    Some(c) => c,
                    None => match self.modules[0].children.get(s) {
                        Some(&c) => c,
                        None => return false,
                    },
                },
            };
        }
        true
    }

    /// The key of the type that `written` (`P`, `b::P`, `crate::b::P`, an alias bound by `use`) denotes in `module`.
    pub(crate) fn type_key<'a>(&self, module: usize, written: &'a str) -> TypeKey<'a> {
        if self.dup_types.is_empty() {
            return TypeKey::Written(written);
        }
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

    /// Is `written` (a trait path as written in `module`) a trait of the program? Decided through the module's own scope
    /// (`type_key`): a trait that `module` neither declares nor imports is no trait there, as in Rust.
    pub(crate) fn is_trait_name(&self, module: usize, written: &str) -> bool {
        self.traits.contains_key(&*self.type_key(module, written))
    }

    /// The type key of a user struct or enum value (`None`: a builtin type, which has no user methods).
    fn user_type_key(recv: &Value) -> Option<String> {
        match recv {
            Value::Struct(s) if &*s.name != "__Entry" => Some(s.name.to_string()),
            Value::Enum(e) if !matches!(&*e.ty, "Option" | "Result" | "Ordering") => Some(e.ty.to_string()),
            _ => None,
        }
    }

    /// The method `Trait::method(x, ..)` calls on `recv`: the one implemented for the trait `trait_written` names in the
    /// current module, so a type implementing two same-named traits dispatches by the trait written. A user type that does
    /// not implement that trait is an error (Rust's E0277), never another trait's or an inherent method of the same name.
    pub(crate) fn trait_method(&self, recv: &Value, trait_written: &str, method: &str) -> Result<Option<Rc<FuncDef>>, RuntimeError> {
        let tr_key = self.type_key(self.scope.module, trait_written).to_string();
        let Some(tn) = Self::user_type_key(recv).filter(|_| self.traits.contains_key(&tr_key)) else {
            return Ok(self.find_user_method(recv, method));
        };
        match self.methods.get(&(tn.clone(), format!("{tr_key}::{method}"))) {
            Some(f) => Ok(Some(f.clone())),
            None => Err(RuntimeError::new(
                ErrorKind::Semantic,
                format!("the trait bound `{tn}: {}` is not satisfied: `{tn}` does not implement `{}` (E0277)", display_type_name(&tr_key), display_type_name(&tr_key)),
            )),
        }
    }

    /// Is trait `key` in scope in `module` (declared there, or imported under any name, through the `use` fallbacks)?
    fn trait_in_scope(&self, module: usize, key: &str) -> bool {
        let mut m = Some(module);
        while let Some(cur) = m {
            if self.trait_home.get(key) == Some(&cur) {
                return true;
            }
            if self.modules[cur].imports.keys().any(|n| self.type_key_in(cur, n, 0) == key) {
                return true;
            }
            m = self.modules[cur].fallback;
        }
        false
    }

    /// The method `recv.method(..)` calls. Inside a trait's default method, `self.m()` for a method the trait declares is that
    /// trait's `m` (`Self: Trait`). Elsewhere a method two traits provide, with both in scope and no inherent method of the
    /// name, is ambiguous (E0034): call it as `Trait::m(x)`.
    pub(crate) fn resolve_method(&self, recv: &Value, method: &str) -> Result<Option<Rc<FuncDef>>, RuntimeError> {
        let Some(tn) = Self::user_type_key(recv) else { return Ok(None) };
        if let Some(tr) = &self.scope.bound_trait {
            let own = self.trait_methods.get(&**tr).is_some_and(|ms| ms.iter().any(|m| m.name == method));
            if own && self.scope.self_ty.as_deref() == Some(tn.as_str()) {
                if let Some(f) = self.methods.get(&(tn.clone(), format!("{tr}::{method}"))) {
                    return Ok(Some(f.clone()));
                }
            }
        }
        let key = (tn, method.to_string());
        if !self.ambiguous_methods.is_empty() && self.ambiguous_methods.contains(&key) && !self.inherent_methods.contains(&key) {
            let visible: Vec<&String> = self.method_traits[&key].iter().filter(|t| self.trait_in_scope(self.scope.module, t)).collect();
            if let [only] = visible.as_slice() {
                return Ok(self.methods.get(&(key.0.clone(), format!("{only}::{method}"))).cloned());
            }
            if visible.len() > 1 {
                let names: Vec<String> = visible.iter().map(|t| format!("`{t}`")).collect();
                return Err(RuntimeError::new(
                    ErrorKind::Semantic,
                    format!("multiple applicable items in scope: `{}::{method}` is provided by the traits {} (E0034); call it as `Trait::{method}(x)`", key.0, names.join(" and ")),
                ));
            }
        }
        Ok(self.methods.get(&key).cloned())
    }

    /// Does the type name written in a pattern or path denote type `key`?
    pub(crate) fn written_type_is(&self, written: &str, key: &str) -> bool {
        if self.dup_types.is_empty() {
            return display_type_name(written) == key;
        }
        *self.type_key(self.scope.module, written) == *key
    }
}
