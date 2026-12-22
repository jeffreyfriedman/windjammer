//! Builtin (native) standard library: an extensible registry of methods, functions and constants.
//!
//! Adding a stdlib method = one `reg.pure/mutating/place(Kind, "name", fn)` call in the
//! module for that type. Nothing else in the interpreter needs to change.

use super::engine::Interpreter;
use super::error::{panic_ctl, semantic, unsupported, R};
use super::int::IntTy;
use super::value::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod arena;
pub(crate) mod channel;
mod enumerable;
mod iter;
mod map;
mod num;
mod option;
mod seq;
mod shared;
mod std_cap;
mod std_caps_rt;
mod std_mcp;
mod json_codec;
mod std_data;
mod std_extra;
mod std_fns;
pub(crate) mod std_proc;
mod std_legacy;
mod std_runtime_gaps;
mod test_assert;
pub mod std_http;
pub(crate) mod std_net;
mod std_http_server;
mod std_config;
mod std_ordered;
// SQLite is C: not in the browser playground's wasm build (ADR-0034); `db::*` is an unknown function there
#[cfg(not(target_arch = "wasm32"))]
mod std_db;
pub(crate) mod std_sys;
pub(crate) mod sync;
pub(crate) mod thread;
pub(crate) mod time;
mod text;

pub use seq::collect_into;
pub use std_fns::assoc_numeric;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Any,
    Unit,
    Bool,
    Int,
    Float,
    Char,
    Str,
    Vec,
    Tuple,
    Map,
    Set,
    Range,
    Iter,
    Option,
    Result,
    Ordering,
    Entry,
    Struct,
    Enum,
    Func,
    Formatter,
    Rc,
    Cell,
    Native,
}

impl Kind {
    pub fn of(v: &Value) -> Kind {
        match v {
            Value::Unit => Kind::Unit,
            Value::Bool(_) => Kind::Bool,
            Value::Int(..) => Kind::Int,
            Value::Float(..) => Kind::Float,
            Value::Char(_) => Kind::Char,
            Value::Str(_) => Kind::Str,
            Value::Vec(_) => Kind::Vec,
            Value::Tuple(_) => Kind::Tuple,
            Value::Map(_) => Kind::Map,
            Value::Set(_) => Kind::Set,
            Value::Range(..) => Kind::Range,
            Value::Iter(_) => Kind::Iter,
            Value::Enum(e) => match &*e.ty {
                "Option" => Kind::Option,
                "Result" => Kind::Result,
                "Ordering" => Kind::Ordering,
                _ => Kind::Enum,
            },
            Value::Struct(s) if &*s.name == "__Entry" => Kind::Entry,
            Value::Struct(_) => Kind::Struct,
            Value::Func(_) => Kind::Func,
            Value::Formatter(_) => Kind::Formatter,
            Value::Ref(_) => Kind::Any,
            Value::Rc(_) | Value::Weak(_) => Kind::Rc,
            Value::Cell(..) => Kind::Cell,
            Value::Native(_) => Kind::Native,
        }
    }

    /// Name under which `impl Trait for <builtin type>` is registered.
    pub fn type_alias(self) -> &'static str {
        match self {
            Kind::Str => "String",
            Kind::Vec => "Vec",
            Kind::Map => "HashMap",
            Kind::Set => "HashSet",
            Kind::Float => "f64",
            Kind::Bool => "bool",
            Kind::Char => "char",
            Kind::Int => "i64",
            Kind::Option => "Option",
            Kind::Result => "Result",
            _ => "",
        }
    }
}

pub type PureFn = fn(&mut Interpreter, &Value, Vec<Value>) -> R;
pub type MutFn = fn(&mut Interpreter, &mut Value, Vec<Value>) -> R;
pub type PlaceFn = fn(&mut Interpreter, Place, Vec<Value>) -> R;
pub type FnImpl = fn(&mut Interpreter, Vec<Value>) -> R;

#[derive(Clone, Copy)]
pub enum MethodImpl {
    /// Reads the receiver.
    Pure(PureFn),
    /// Mutates the receiver in place (receiver taken out of its place while running).
    Mut(MutFn),
    /// Needs the receiver's address (returns references into it).
    Place(PlaceFn),
}

/// A registered function and, once asked, whether a call to it goes through the effect port (decided once from its registered
/// path; the answer depends on the path alone).
struct Entry {
    f: FnImpl,
    /// 0: not decided yet, 1: not routed, 2: routed.
    routed: std::sync::atomic::AtomicU8,
}

#[derive(Default)]
pub struct Registry {
    methods: HashMap<(Kind, &'static str), MethodImpl>,
    funcs: HashMap<&'static str, Entry>,
    /// The module root of every module-qualified function path registered (`fs` for `fs::read`), recorded by
    /// [`Self::func`]: the std modules this interpreter provides, decided by registration, never by a name search.
    module_roots: HashSet<&'static str>,
    consts: HashMap<String, Value>,
    types: HashSet<&'static str>,
    /// Field names of host struct types a program may construct with a struct literal (test requests).
    struct_fields: HashMap<&'static str, &'static [&'static str]>,
    mutating: HashSet<&'static str>,
    natives: HashMap<&'static str, HashMap<&'static str, PureFn>>,
}

impl Registry {
    pub fn standard() -> Registry {
        let mut r = Registry::default();
        num::register(&mut r);
        text::register(&mut r);
        seq::register(&mut r);
        enumerable::register(&mut r);
        map::register(&mut r);
        option::register(&mut r);
        option::register_chain(&mut r);
        std_fns::register(&mut r);
        test_assert::register(&mut r);
        shared::register(&mut r);
        arena::register(&mut r);
        std_sys::register(&mut r);
        std_cap::register(&mut r);
        std_caps_rt::register(&mut r);
        std_mcp::register(&mut r);
        std_data::register(&mut r);
        std_proc::register(&mut r);
        std_runtime_gaps::register(&mut r);
        std_legacy::register(&mut r);
        std_extra::register(&mut r);
        std_http::register(&mut r);
        std_http_server::register(&mut r);
        std_net::register(&mut r);
        std_config::register(&mut r);
        std_ordered::register(&mut r);
        #[cfg(not(target_arch = "wasm32"))]
        std_db::register(&mut r);
        channel::register(&mut r);
        sync::register(&mut r);
        thread::register(&mut r);
        time::register(&mut r);
        r
    }

    /// Method of a host object type (`Registry::native("Sender", "send", f)`).
    pub fn native(&mut self, ty: &'static str, name: &'static str, f: PureFn) {
        self.natives.entry(ty).or_default().insert(name, f);
    }
    pub fn native_method(&self, ty: &str, name: &str) -> Option<PureFn> {
        self.natives.get(ty).and_then(|m| m.get(name)).copied()
    }

    pub fn pure(&mut self, k: Kind, name: &'static str, f: PureFn) {
        self.methods.insert((k, name), MethodImpl::Pure(f));
    }
    pub fn mutating(&mut self, k: Kind, name: &'static str, f: MutFn) {
        self.methods.insert((k, name), MethodImpl::Mut(f));
        self.mutating.insert(name);
    }
    pub fn place(&mut self, k: Kind, name: &'static str, f: PlaceFn) {
        self.methods.insert((k, name), MethodImpl::Place(f));
        self.mutating.insert(name);
    }
    pub fn func(&mut self, path: &'static str, f: FnImpl) {
        if let Some((root, _)) = path.split_once("::") {
            self.module_roots.insert(root);
        }
        self.funcs.insert(path, Entry { f, routed: std::sync::atomic::AtomicU8::new(0) });
    }
    pub fn add_const(&mut self, path: impl Into<String>, v: Value) {
        self.consts.insert(path.into(), v);
    }
    pub fn constructible(&mut self, name: &'static str, fields: &'static [&'static str]) {
        self.struct_fields.insert(name, fields);
    }
    pub fn constructible_fields(&self, name: &str) -> Option<&'static [&'static str]> {
        self.struct_fields.get(name).copied()
    }
    pub fn type_name(&mut self, name: &'static str) {
        self.types.insert(name);
    }

    pub fn is_mutating_name(&self, name: &str) -> bool {
        self.mutating.contains(name)
    }
    pub fn has_type(&self, name: &str) -> bool {
        self.types.contains(name)
    }

    pub fn method(&self, k: Kind, name: &str) -> Option<MethodImpl> {
        if let Some(m) = self.methods.get(&(k, name)) {
            return Some(*m);
        }
        if matches!(k, Kind::Range | Kind::Vec | Kind::Map | Kind::Set) {
            if let Some(m) = self.methods.get(&(Kind::Iter, name)) {
                return Some(*m);
            }
        }
        self.methods.get(&(Kind::Any, name)).copied()
    }

    pub fn has_method(&self, k: Kind, name: &str) -> bool {
        self.method(k, name).is_some()
    }

    /// Look a function up by path, dropping leading segments (`std::collections::HashMap::new`
    /// matches `HashMap::new`).
    pub fn function(&self, path: &str) -> Option<FnImpl> {
        self.entry(path).map(|(_, e)| e.f)
    }

    fn entry(&self, path: &str) -> Option<(&'static str, &Entry)> {
        let mut p = path;
        loop {
            if let Some((k, e)) = self.funcs.get_key_value(p) {
                return Some((*k, e));
            }
            match p.split_once("::") {
                Some((_, rest)) => p = rest,
                None => return None,
            }
        }
    }

    /// The function for `path` and whether calling it goes through the effect port. One lookup serves both: the routing answer is
    /// kept with the registered function, so a call does not decide it again by name (`effect_port::routed` runs once per function).
    pub fn function_routed(&self, path: &str) -> Option<(FnImpl, bool)> {
        use std::sync::atomic::Ordering::Relaxed;
        let (key, e) = self.entry(path)?;
        let routed = match e.routed.load(Relaxed) {
            1 => false,
            2 => true,
            _ => {
                let r = super::effect_port::routed(key);
                e.routed.store(if r { 2 } else { 1 }, Relaxed);
                r
            }
        };
        Some((e.f, routed))
    }
    /// Every method name the interpreter implements (builtin kinds and host-object methods), sorted and deduplicated.
    /// The method-parity gate (`tests/interpreter_method_parity_test.rs`) holds each one against the surface table.
    pub fn method_names(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.methods.keys().map(|(_, n)| *n).collect();
        v.extend(self.natives.values().flat_map(|m| m.keys().copied()));
        v.sort_unstable();
        v.dedup();
        v
    }
    /// The methods registered for exactly this kind of receiver (not the ones it reaches through `Kind::Any` or the
    /// iterator fall-through), sorted, with whether each changes its receiver. The std lowering table's interpreter
    /// parity gate (`tests/std_lowering_table_test.rs`) holds them against the declarations.
    pub fn methods_of(&self, k: Kind) -> Vec<(&'static str, bool)> {
        let mut v: Vec<(&'static str, bool)> = self.methods.iter().filter(|((kind, _), _)| *kind == k).map(|((_, n), m)| (*n, !matches!(m, MethodImpl::Pure(_)))).collect();
        v.sort_unstable();
        v
    }
    /// Every registered function path, sorted (audits: `caps.rs` requires each authority-module builtin to be classified).
    #[cfg(test)]
    pub fn function_paths(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.funcs.keys().copied().collect();
        v.sort_unstable();
        v
    }
    pub fn has_function(&self, path: &str) -> bool {
        self.function(path).is_some()
    }

    /// Is `root` a std module this interpreter registers functions under (`fs` for `fs::read`)? A path whose first
    /// segment is `root` reaches the registry; any other first segment (a dependency, an undeclared module) does not.
    pub fn provides_module(&self, root: &str) -> bool {
        self.module_roots.contains(root)
    }

    pub fn constant(&self, path: &str) -> Option<Value> {
        let mut p = path;
        loop {
            if let Some(v) = self.consts.get(p) {
                return Some(v.clone());
            }
            match p.split_once("::") {
                Some((_, rest)) => p = rest,
                None => return None,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Argument helpers
// ---------------------------------------------------------------------------

// The one-body gate (scripts/wj/std_onebody_gate.wj) checks that the helpers listed in
// tests/ledgers/std_onebody_conversions.txt only convert: `arg`, `arg_val`, `arg_int`, `arg_str`, `text_of` and `u16_of`
// here, the rest in `std_data.rs` and `std_http.rs`. Their bodies, and the adapters that call them, name every function by
// its full path, so no import, local item or trait method can stand in for one.

/// Argument `i` with `&`/`&mut` references followed. An `Rc` handle is kept (so storing it keeps
/// the sharing); the typed helpers below look through it.
pub(crate) fn arg(args: &[Value], i: usize, what: &str) -> R<Value> {
    crate::interpreter::place::strip_refs(std::option::Option::ok_or_else(
        std::option::Option::map(<[_]>::get(args, i), std::clone::Clone::clone),
        || crate::interpreter::error::missing_argument(what, i),
    )?)
}

fn arg_val(args: &[Value], i: usize, what: &str) -> R<Value> {
    crate::interpreter::place::deref_value(crate::interpreter::builtins::arg(args, i, what)?)
}

pub(crate) fn arg_int(args: &[Value], i: usize, what: &str) -> R<i128> {
    match crate::interpreter::builtins::arg_val(args, i, what)? {
        crate::interpreter::value::Value::Int(n, _) => Ok(n),
        other => Err(crate::interpreter::error::wrong_kind(
            what,
            "an integer",
            &crate::interpreter::value::Value::type_name(&other),
        )),
    }
}

pub(crate) fn arg_usize(args: &[Value], i: usize, what: &str) -> R<usize> {
    let n = arg_int(args, i, what)?;
    usize::try_from(n).map_err(|_| panic_ctl(format!("`{}`: value {} is out of range for usize", what, n)))
}

pub(crate) fn arg_str(args: &[Value], i: usize, what: &str) -> R<Rc<String>> {
    match crate::interpreter::builtins::arg_val(args, i, what)? {
        crate::interpreter::value::Value::Str(text) => Ok(text),
        crate::interpreter::value::Value::Char(c) => {
            Ok(std::rc::Rc::new(std::string::String::from(c)))
        }
        other => Err(crate::interpreter::error::wrong_kind(
            what,
            "a string",
            &crate::interpreter::value::Value::type_name(&other),
        )),
    }
}

/// The text of a string value; `what` names it in the error.
fn text_of(v: &Value, what: &str) -> R<String> {
    Ok(std::string::String::clone(
        &*crate::interpreter::builtins::arg_str(std::slice::from_ref(v), 0, what)?,
    ))
}

/// The number in an integer value as a `u16` (a port, a status code); `what` names it in the error.
fn u16_of(v: &Value, what: &str) -> R<u16> {
    std::result::Result::map_err(
        std::primitive::u16::try_from(crate::interpreter::builtins::arg_int(
            std::slice::from_ref(v),
            0,
            what,
        )?),
        |e| {
            crate::interpreter::error::wrong_kind(
                what,
                "0 to 65535",
                &std::string::ToString::to_string(&e),
            )
        },
    )
}

pub(crate) fn arg_f64(args: &[Value], i: usize, what: &str) -> R<f64> {
    match arg_val(args, i, what)? {
        Value::Float(f, _) => Ok(f),
        Value::Int(n, IntTy::Lit) => Ok(n as f64),
        other => Err(semantic(format!("`{}` expects a float, found {}", what, other.type_name()))),
    }
}

pub(crate) fn new_iter(items: Vec<Value>) -> Value {
    Value::Iter(IterState::from_items(items))
}

pub(crate) fn ordering(o: std::cmp::Ordering) -> Value {
    match o {
        std::cmp::Ordering::Less => Value::std_enum("Ordering", "Less", 0, Payload::Unit),
        std::cmp::Ordering::Equal => Value::std_enum("Ordering", "Equal", 1, Payload::Unit),
        std::cmp::Ordering::Greater => Value::std_enum("Ordering", "Greater", 2, Payload::Unit),
    }
}

pub(crate) fn ordering_of(v: &Value) -> Option<std::cmp::Ordering> {
    match v {
        Value::Enum(e) if &*e.ty == "Ordering" => Some(match e.idx {
            0 => std::cmp::Ordering::Less,
            1 => std::cmp::Ordering::Equal,
            _ => std::cmp::Ordering::Greater,
        }),
        _ => None,
    }
}


#[cfg(test)]
mod routing_tests {
    use super::*;

    /// A function registered once carries the routing answer that deciding by name gives, however the call path is spelled.
    #[test]
    fn the_routing_kept_with_a_function_is_the_routing_by_name() {
        let r = Registry::standard();
        let mut checked = 0;
        for key in r.funcs.keys().copied().collect::<Vec<_>>() {
            for spelled in [key.to_string(), format!("std::{key}"), format!("a::b::{key}")] {
                let (_, routed) = r.function_routed(&spelled).unwrap_or_else(|| panic!("{spelled} does not resolve"));
                assert_eq!(routed, crate::interpreter::effect_port::routed(&spelled), "{spelled}");
                checked += 1;
            }
        }
        assert!(checked > 1000, "{checked}");
    }
}
