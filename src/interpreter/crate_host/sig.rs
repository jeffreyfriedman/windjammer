//! Surface functions as the crate host sees them: the wire type of every parameter and of the result.
//!
//! A surface (ADR-0026) declares a crate function in Windjammer types. The passing convention is the compiled
//! build's (`compiler::rust_surface_metadata`): `string` parameters are `&str`, `&T` / `&mut T` borrow a `T`,
//! everything else is owned. The host decodes owned values and borrows them for the call, so a `&mut T`
//! parameter is copy-in/copy-out: the host sends the value back and the interpreter writes it to the place.

use crate::ir::effect_facts::EffectKind;
use crate::parser::{FunctionDecl, Type};
use std::collections::BTreeSet;

/// The types that cross the crate-host pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireTy {
    Unit,
    /// A Rust integer type by name (`i64`, `usize`, ...).
    Int(&'static str),
    /// `f32` or `f64`.
    Float(&'static str),
    Bool,
    Char,
    Str,
    Vec(Box<WireTy>),
    Option(Box<WireTy>),
    Result(Box<WireTy>, Box<WireTy>),
    Tuple(Vec<WireTy>),
    /// An opaque crate type (`crate::Type`, ADR-0031): the value lives in the host, the program holds a handle.
    Handle(String),
    /// A value struct (`crate::Type` with the surface's fields in declaration order, ADR-0031 "Value structs"): copied
    /// across field by field, encoded exactly as a tuple of its fields.
    Struct { name: String, fields: Vec<(String, WireTy)> },
}

/// How a parameter is handed to the crate function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Owned,
    /// `&T` (and `string` as `&str`): the host borrows its decoded copy.
    Borrow,
    /// `&mut T`: copy-in/copy-out.
    BorrowMut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateFnSig {
    /// Crate name as a path names it (`-` written `_`).
    pub krate: String,
    pub name: String,
    pub params: Vec<(String, Pass, WireTy)>,
    pub ret: WireTy,
    /// Declared effects: `Some(empty)` for `@pure`, `Some(set)` for `@uses(..)`, `None` for `ffi(<crate>)`.
    pub effects: Option<BTreeSet<EffectKind>>,
    /// Parameters monomorphised from `T: AsRef<[u8]>` (declared `&Vec<u8>`): Rust also takes a string there, so a
    /// `string` argument crosses as its UTF-8 bytes, as in the compiled call.
    pub bytes_or_str: Vec<usize>,
    /// The Rust callee when it is not `::krate::name`: a package's own Rust half (`::wj_pkg_hy::trace_ffi::frame_count`,
    /// docs/design/interp-package-rust-half.md). Such functions are not a crate a path names (`serves_crate`).
    pub call: Option<String>,
    /// The `ffi(..)` grant resource when it is not the crate: an `extern fn` is gated by its name, as before.
    pub ffi: Option<String>,
}

impl CrateFnSig {
    /// `crate::name`, the key of the host's dispatch table and of the effect log.
    pub fn path(&self) -> String {
        format!("{}::{}", self.krate, self.name)
    }
}

const INTS: &[&str] = &["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "usize"];

/// The opaque types and value structs of one crate's surface, for mapping type names to handles and values.
#[derive(Debug, Clone, Default)]
pub struct Opaque<'a> {
    pub krate: &'a str,
    pub types: &'a [String],
    /// The surface's value structs (`pub struct Pair { a: u32 }`).
    pub values: &'a [crate::package::rust_surface::ValueStruct],
    /// The type of the `impl` block being read (what `Self` names).
    pub self_ty: Option<&'a str>,
}

impl Opaque<'_> {
    fn handle(&self, name: &str) -> Option<WireTy> {
        let name = if name == "Self" { self.self_ty? } else { name };
        self.types.iter().any(|t| t == name).then(|| WireTy::Handle(format!("{}::{name}", self.krate)))
    }
}

/// The wire type of an owned surface type with no crate types in scope.
pub fn wire_of(t: &Type) -> Result<WireTy, String> {
    wire_in(t, &Opaque::default())
}

/// The wire type of an owned surface type, or the type as written when it cannot cross.
pub fn wire_in(t: &Type, o: &Opaque<'_>) -> Result<WireTy, String> {
    wire_rec(t, o, &mut Vec::new())
}

/// The wire type of the value struct `name` of `o`'s surface; `outer` holds the structs being resolved (a struct that
/// contains itself, directly or through another struct, has no finite encoding and is refused).
fn value_struct(name: &str, o: &Opaque<'_>, outer: &mut Vec<String>) -> Option<Result<WireTy, String>> {
    let v = o.values.iter().find(|v| v.name == name)?;
    if outer.iter().any(|n| n == name) {
        return Some(Err(format!("{name} (a value struct that contains itself)")));
    }
    outer.push(name.to_string());
    let mut fields = Vec::with_capacity(v.fields.len());
    for (f, t) in &v.fields {
        match wire_rec(t, o, outer) {
            Ok(w) => fields.push((f.clone(), w)),
            Err(shown) => {
                outer.pop();
                return Some(Err(format!("{shown} (field `{name}.{f}`)")));
            }
        }
    }
    outer.pop();
    Some(Ok(WireTy::Struct { name: format!("{}::{name}", o.krate), fields }))
}

fn wire_rec(t: &Type, o: &Opaque<'_>, outer: &mut Vec<String>) -> Result<WireTy, String> {
    let shown = || crate::type_display::format_wj_type(t);
    Ok(match t {
        Type::Int => WireTy::Int("i64"),
        Type::Int32 => WireTy::Int("i32"),
        Type::Uint => WireTy::Int("u64"),
        Type::Float => WireTy::Float("f64"),
        Type::Bool => WireTy::Bool,
        Type::String => WireTy::Str,
        Type::Custom(n) => match n.as_str() {
            "int" => WireTy::Int("i64"),
            "uint" => WireTy::Int("u64"),
            "float" | "f64" => WireTy::Float("f64"),
            "f32" => WireTy::Float("f32"),
            "bool" => WireTy::Bool,
            "char" => WireTy::Char,
            "string" | "String" | "str" => WireTy::Str,
            n => match (INTS.iter().find(|i| **i == n), o.handle(n)) {
                (Some(i), _) => WireTy::Int(i),
                (None, Some(h)) => h,
                (None, None) => match value_struct(n, o, outer) {
                    Some(w) => w?,
                    None => return Err(shown()),
                },
            },
        },
        Type::Vec(inner) => WireTy::Vec(Box::new(wire_rec(inner, o, outer)?)),
        Type::Option(inner) => WireTy::Option(Box::new(wire_rec(inner, o, outer)?)),
        Type::Result(a, b) => WireTy::Result(Box::new(wire_rec(a, o, outer)?), Box::new(wire_rec(b, o, outer)?)),
        Type::Tuple(ts) if ts.is_empty() => WireTy::Unit,
        Type::Tuple(ts) => WireTy::Tuple(ts.iter().map(|t| wire_rec(t, o, outer)).collect::<Result<_, _>>()?),
        Type::Parameterized(n, args) => match (n.as_str(), args.as_slice()) {
            ("Vec", [a]) => WireTy::Vec(Box::new(wire_rec(a, o, outer)?)),
            ("Option", [a]) => WireTy::Option(Box::new(wire_rec(a, o, outer)?)),
            ("Result", [a, b]) => WireTy::Result(Box::new(wire_rec(a, o, outer)?), Box::new(wire_rec(b, o, outer)?)),
            _ => return Err(shown()),
        },
        _ => return Err(shown()),
    })
}

fn param_in(t: &Type, o: &Opaque<'_>) -> Result<(Pass, WireTy), String> {
    match t {
        Type::Reference(inner) => Ok((Pass::Borrow, wire_in(inner, o)?)),
        Type::MutableReference(inner) => Ok((Pass::BorrowMut, wire_in(inner, o)?)),
        _ => {
            let w = wire_in(t, o)?;
            // surface `string` parameters are `&str` (ADR-0026)
            Ok((if w == WireTy::Str { Pass::Borrow } else { Pass::Owned }, w))
        }
    }
}

const SUPPORTED: &str = "the crate host carries integers, floats, bool, char, string, Vec, Option, Result, tuples, opaque types declared as `pub struct T {}` and references to them, and value structs declared with their fields";

/// The host signature of one surface function, or why it cannot cross (naming the function and the type).
#[cfg(test)]
pub fn crate_fn_sig(krate: &str, f: &FunctionDecl<'_>) -> Result<CrateFnSig, String> {
    crate_fn_sig_in(&Opaque { krate, types: &[], values: &[], self_ty: None }, f)
}

/// The same, with the crate's opaque types in scope; a method's name is `Type::method` and its receiver is the
/// first parameter (`&self` borrows the handle, `&mut self` borrows it mutably, `self` moves it into the call).
pub fn crate_fn_sig_in(o: &Opaque<'_>, f: &FunctionDecl<'_>) -> Result<CrateFnSig, String> {
    use crate::parser::OwnershipHint;
    let krate = o.krate;
    let name = match o.self_ty {
        Some(t) => format!("{t}::{}", f.name),
        None => f.name.clone(),
    };
    let mut params = Vec::new();
    for p in &f.parameters {
        if p.name == "self" {
            let h = o.handle("Self").ok_or_else(|| format!("`{krate}::{name}`: `self` outside an opaque type's impl"))?;
            let pass = match p.ownership {
                OwnershipHint::Ref => Pass::Borrow,
                OwnershipHint::Mut => Pass::BorrowMut,
                _ => Pass::Owned,
            };
            params.push(("self".to_string(), pass, h));
            continue;
        }
        let (pass, w) = param_in(&p.type_, o).map_err(|t| {
            format!("`{krate}::{name}`: parameter `{}: {t}` cannot cross to the crate host ({SUPPORTED})", p.name)
        })?;
        // `@owned s: string`: the crate takes an owned `String` (the generator's form for Rust `String` parameters)
        let pass = if p.decorators.iter().any(|d| d.name == "owned") { Pass::Owned } else { pass };
        params.push((p.name.clone(), pass, w));
    }
    let ret = match &f.return_type {
        None => WireTy::Unit,
        Some(t) => wire_in(t, o).map_err(|t| format!("`{krate}::{name}`: return type `{t}` cannot cross to the crate host ({SUPPORTED})"))?,
    };
    Ok(CrateFnSig {
        krate: krate.to_string(),
        name,
        params,
        ret,
        effects: crate::ir::effect_facts::analysis::declared_effects(f),
        bytes_or_str: Vec::new(),
        call: None,
        ffi: None,
    })
}

/// `// monomorph f(p: &[u8], q: &str)` lines the generator writes before a monomorphised function: for each
/// function, the parameters instantiated at `&[u8]`.
pub fn byte_monomorphs(surface_text: &str) -> Vec<(String, Vec<String>)> {
    surface_text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("// monomorph "))
        .filter_map(|rest| {
            let (name, params) = rest.split_once('(')?;
            let params = params.trim_end().strip_suffix(')')?;
            let bytes = params
                .split(',')
                .filter_map(|p| p.split_once(':'))
                .filter(|(_, t)| t.trim() == "&[u8]")
                .map(|(n, _)| n.trim().to_string())
                .collect::<Vec<_>>();
            Some((name.trim().to_string(), bytes))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sigs(text: &str) -> Vec<Result<CrateFnSig, String>> {
        let s = crate::package::rust_surface::parse_surface("demo", PathBuf::from("rust/demo.wji"), text.to_string());
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        s.fns.iter().map(|f| crate_fn_sig("demo", f)).collect()
    }

    #[test]
    fn the_generated_surface_shapes_map() {
        let got = sigs(
            "@pure\npub fn levenshtein(a: string, b: string) -> usize\npub fn split(s: string) -> Option<Vec<string>>\npub fn hash(buf: &Vec<u8>) -> u32\npub fn fill(v: &mut Vec<i64>, n: i64)\npub fn pair(x: f32) -> Result<(i32, char), string>\n",
        );
        let got: Vec<CrateFnSig> = got.into_iter().map(|r| r.unwrap()).collect();
        assert_eq!(got[0].params[0], ("a".into(), Pass::Borrow, WireTy::Str));
        assert_eq!(got[0].ret, WireTy::Int("usize"));
        assert_eq!(got[0].effects, Some(BTreeSet::new()));
        assert_eq!(got[1].ret, WireTy::Option(Box::new(WireTy::Vec(Box::new(WireTy::Str)))));
        assert_eq!(got[1].effects, None);
        assert_eq!(got[2].params[0], ("buf".into(), Pass::Borrow, WireTy::Vec(Box::new(WireTy::Int("u8")))));
        assert_eq!(got[3].params[0].1, Pass::BorrowMut);
        assert_eq!(got[3].params[1], ("n".into(), Pass::Owned, WireTy::Int("i64")));
        assert_eq!(got[3].ret, WireTy::Unit);
        assert_eq!(
            got[4].ret,
            WireTy::Result(Box::new(WireTy::Tuple(vec![WireTy::Int("i32"), WireTy::Char])), Box::new(WireTy::Str))
        );
        assert_eq!(got[4].params[0].2, WireTy::Float("f32"));
        assert_eq!(got[4].path(), "demo::pair");
    }

    #[test]
    fn opaque_types_are_handles_and_methods_take_the_receiver_first() {
        let text = "pub struct Counter {}\nimpl Counter {\n    pub fn new(start: i64) -> Counter\n    pub fn bump(&mut self) -> i64\n    pub fn get(&self) -> i64\n    pub fn twin(&self) -> Option<Self>\n}\npub fn total(c: &Counter, n: i64) -> i64\n";
        let s = crate::package::rust_surface::parse_surface("ctr", PathBuf::from("rust/ctr.wji"), text.to_string());
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let h = WireTy::Handle("ctr::Counter".into());
        let free = Opaque { krate: "ctr", types: &s.types, values: &s.values, self_ty: None };
        let total = crate_fn_sig_in(&free, s.get("total").unwrap()).unwrap();
        assert_eq!(total.params[0], ("c".into(), Pass::Borrow, h.clone()));
        let m = Opaque { self_ty: Some("Counter"), ..free.clone() };
        let new = crate_fn_sig_in(&m, s.get("Counter::new").unwrap()).unwrap();
        assert_eq!((new.name.as_str(), new.path().as_str(), &new.ret), ("Counter::new", "ctr::Counter::new", &h));
        let bump = crate_fn_sig_in(&m, s.get("Counter::bump").unwrap()).unwrap();
        assert_eq!(bump.params[0], ("self".into(), Pass::BorrowMut, h.clone()));
        let get = crate_fn_sig_in(&m, s.get("Counter::get").unwrap()).unwrap();
        assert_eq!(get.params[0].1, Pass::Borrow);
        let twin = crate_fn_sig_in(&m, s.get("Counter::twin").unwrap()).unwrap();
        assert_eq!(twin.ret, WireTy::Option(Box::new(h)));
        // without the type in scope it does not cross
        assert!(crate_fn_sig("ctr", s.get("total").unwrap()).is_err());
    }

    #[test]
    fn byte_monomorphs_are_read_from_the_generator_comments() {
        let text = "// monomorph encode(data: &[u8])\npub fn encode(data: &Vec<u8>) -> string\n// monomorph join(a: &str, b: &[u8])\npub fn join(a: string, b: &Vec<u8>) -> string\n";
        assert_eq!(byte_monomorphs(text), vec![("encode".to_string(), vec!["data".to_string()]), ("join".to_string(), vec!["b".to_string()])]);
    }

    #[test]
    fn an_owned_string_parameter_is_passed_by_value() {
        let got = sigs("pub fn take(@owned s: string, t: string) -> usize\n");
        let f = got[0].clone().unwrap();
        assert_eq!(f.params[0], ("s".into(), Pass::Owned, WireTy::Str));
        assert_eq!(f.params[1], ("t".into(), Pass::Borrow, WireTy::Str));
    }

    #[test]
    fn a_type_that_cannot_cross_is_named() {
        let got = sigs("pub fn compile(p: string) -> Regex\npub fn take(m: HashMap<string, int>)\n");
        let e0 = got[0].clone().unwrap_err();
        assert!(e0.contains("`demo::compile`: return type `Regex` cannot cross"), "{e0}");
        let e1 = got[1].clone().unwrap_err();
        assert!(e1.contains("`demo::take`: parameter `m: HashMap<"), "{e1}");
    }

    #[test]
    fn value_structs_cross_as_their_fields_in_declaration_order() {
        let text = "pub struct Pair {\n    pub a: u32,\n    pub b: string,\n}\npub struct Nested {\n    pub p: Pair,\n    pub v: Vec<Pair>,\n    pub o: Option<Pair>,\n}\npub fn f(n: Nested) -> Pair\n";
        let s = crate::package::rust_surface::parse_surface("fx", PathBuf::from("rust/fx.wji"), text.to_string());
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let o = Opaque { krate: "fx", types: &s.types, values: &s.values, self_ty: None };
        let f = crate_fn_sig_in(&o, s.get("f").unwrap()).unwrap();
        let pair = WireTy::Struct { name: "fx::Pair".into(), fields: vec![("a".into(), WireTy::Int("u32")), ("b".into(), WireTy::Str)] };
        assert_eq!(f.ret, pair);
        let nested = WireTy::Struct {
            name: "fx::Nested".into(),
            fields: vec![
                ("p".into(), pair.clone()),
                ("v".into(), WireTy::Vec(Box::new(pair.clone()))),
                ("o".into(), WireTy::Option(Box::new(pair))),
            ],
        };
        assert_eq!(f.params[0], ("n".into(), Pass::Owned, nested));
    }

    #[test]
    fn a_value_struct_that_contains_itself_or_an_uncrossable_field_is_named() {
        let text = "pub struct Node {\n    pub next: Option<Node>,\n}\npub struct Bad {\n    pub m: HashMap<string, int>,\n}\npub fn f(n: Node)\npub fn g() -> Bad\n";
        let s = crate::package::rust_surface::parse_surface("fx", PathBuf::from("rust/fx.wji"), text.to_string());
        let o = Opaque { krate: "fx", types: &s.types, values: &s.values, self_ty: None };
        let e = crate_fn_sig_in(&o, s.get("f").unwrap()).unwrap_err();
        assert!(e.contains("Node (a value struct that contains itself)"), "{e}");
        let e = crate_fn_sig_in(&o, s.get("g").unwrap()).unwrap_err();
        assert!(e.contains("(field `Bad.m`)"), "{e}");
    }
}
