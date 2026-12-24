//! Host bridge for `extern fn` (ADR-0023): the interpreter calls the project's Rust code through a
//! dynamic library compiled once and cached (built by `cli::host_build`; this module never spawns cargo).
//!
//! The compiled path declares `extern fn f(a: int, s: string) -> string` as `extern "C" { fn f(a: i64,
//! s: FfiString) -> FfiString; }` and links the project's hand-written Rust. The bridge library links the
//! same Rust and adds one uniform shim per extern fn, `__wj_shim_<name>(args, n, out) -> i32`, that converts
//! [`WjVal`]s to the C signature and calls the real symbol. Both paths call the same Rust code through the
//! same C ABI. Types that cannot cross are rejected by name before anything runs.

use super::engine::Interpreter;
use super::error::{semantic, unsupported, R};
use super::int::IntTy;
use super::value::{FloatTy, Value};
use crate::parser::{Item, Program, Type};
use std::collections::HashMap;
use std::rc::Rc;

/// One value across the bridge. `tag`: 0 unit, 1 int, 2 float, 3 bool, 4 string (ptr/len, UTF-8). An out-parameter
/// (`&mut x`) goes in with the scalar's current value and its tag; the shim lends Rust a pointer to a local copy and
/// stores the result back into the same `WjVal`, which the host then writes to the variable (ADR-0023 Amendment 1).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WjVal {
    pub tag: u32,
    pub i: i64,
    pub f: f64,
    pub ptr: *const u8,
    pub len: usize,
}

impl WjVal {
    fn zero() -> Self {
        WjVal { tag: 0, i: 0, f: 0.0, ptr: std::ptr::null(), len: 0 }
    }
}

/// Bridgeable kinds and their C type in the compiled path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abi {
    Unit,
    Int(&'static str),
    Float(&'static str),
    Bool,
    Str,
    /// `&mut int`, `*mut i32`, ...: a scalar the callee may write through its pointer.
    OutInt(&'static str),
    OutFloat(&'static str),
    OutBool,
}

impl Abi {
    fn rust(self) -> String {
        match self {
            Abi::Unit => "()".into(),
            Abi::Int(t) | Abi::Float(t) => t.into(),
            Abi::Bool => "bool".into(),
            Abi::Str => "FfiString".into(),
            Abi::OutInt(t) | Abi::OutFloat(t) => format!("*mut {}", t),
            Abi::OutBool => "*mut bool".into(),
        }
    }
}

/// Map a declared Windjammer type to its bridge ABI (mirrors the compiled `extern "C"` signature).
pub fn abi_of(t: Option<&Type>) -> Result<Abi, String> {
    let Some(t) = t else { return Ok(Abi::Unit) };
    let shown = || crate::type_display::format_wj_type(t);
    let name = match t {
        Type::Int => "i64",
        Type::Int32 => "i32",
        Type::Uint => "u64",
        Type::Float => "f64",
        Type::Bool => "bool",
        Type::String => "string",
        Type::Custom(n) => n.as_str(),
        Type::Reference(inner) => {
            return match abi_of(Some(inner)) {
                Ok(Abi::Str) => Ok(Abi::Str),
                _ => Err(shown()),
            }
        }
        // a `&T` is read-only, so only `&mut` and `*mut` carry a write back
        Type::MutableReference(inner) | Type::RawPointer { mutable: true, pointee: inner } => {
            return match abi_of(Some(inner)) {
                Ok(Abi::Int(t)) => Ok(Abi::OutInt(t)),
                Ok(Abi::Float(t)) => Ok(Abi::OutFloat(t)),
                Ok(Abi::Bool) => Ok(Abi::OutBool),
                _ => Err(shown()),
            }
        }
        _ => return Err(shown()),
    };
    Ok(match name {
        "i64" | "int" => Abi::Int("i64"),
        "i32" => Abi::Int("i32"),
        "i16" => Abi::Int("i16"),
        "i8" => Abi::Int("i8"),
        "u64" | "uint" => Abi::Int("u64"),
        "u32" => Abi::Int("u32"),
        "u16" => Abi::Int("u16"),
        "u8" => Abi::Int("u8"),
        "usize" => Abi::Int("usize"),
        "isize" => Abi::Int("isize"),
        "f64" | "float" => Abi::Float("f64"),
        "f32" => Abi::Float("f32"),
        "bool" => Abi::Bool,
        "string" | "String" | "str" => Abi::Str,
        _ => return Err(shown()),
    })
}

/// The ABI of a return type: as `abi_of`, but a pointer cannot be returned yet (a returned pointer is a handle, a later step).
pub fn ret_abi_of(t: Option<&Type>) -> Result<Abi, String> {
    match abi_of(t)? {
        Abi::OutInt(_) | Abi::OutFloat(_) | Abi::OutBool => Err(t.map(crate::type_display::format_wj_type).unwrap_or_default()),
        a => Ok(a),
    }
}

/// An `extern fn` as the bridge sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternSig {
    pub name: String,
    pub params: Vec<(String, Abi)>,
    pub ret: Abi,
}

impl ExternSig {
    /// The signature of a declared `extern fn`; `None` when a type cannot cross the bridge (nothing can serve it by signature).
    pub(crate) fn of_def(f: &super::engine::FuncDef) -> Option<ExternSig> {
        let params = f.params.iter().map(|p| abi_of(Some(&p.type_)).ok().map(|a| (p.name.clone(), a))).collect::<Option<Vec<_>>>()?;
        Some(ExternSig { name: f.name.clone(), params, ret: ret_abi_of(f.ret).ok()? })
    }
}

const SUPPORTED: &str = "supported: integers, floats, bool, string, and `&mut`/`*mut` of a scalar";

/// Every `extern fn` in the programs, or an error naming the first item whose type cannot cross the bridge.
pub fn extern_signatures(programs: &[&Program<'_>]) -> Result<Vec<ExternSig>, String> {
    fn walk(items: &[Item<'_>], out: &mut Vec<ExternSig>) -> Result<(), String> {
        for it in items {
            match it {
                Item::Function { decl, .. } if decl.is_extern => {
                    let mut params = Vec::new();
                    for p in &decl.parameters {
                        let a = abi_of(Some(&p.type_)).map_err(|t| {
                            format!("extern fn `{}`: parameter `{}: {}` cannot cross the host bridge ({})", decl.name, p.name, t, SUPPORTED)
                        })?;
                        params.push((p.name.clone(), a));
                    }
                    let ret = ret_abi_of(decl.return_type.as_ref()).map_err(|t| {
                        format!("extern fn `{}`: return type `{}` cannot cross the host bridge ({})", decl.name, t, SUPPORTED)
                    })?;
                    if !out.iter().any(|s| s.name == decl.name) {
                        out.push(ExternSig { name: decl.name.clone(), params, ret });
                    }
                }
                Item::Mod { items, .. } => walk(items, out)?,
                _ => {}
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    for p in programs {
        walk(&p.items, &mut out)?;
    }
    Ok(out)
}

/// Rust source of the shim module compiled into the bridge library next to the project's Rust.
pub fn shim_source(sigs: &[ExternSig]) -> String {
    let mut s = String::from(concat!(
        "// generated by wj (host bridge shims, ADR-0023). Do not edit.\n",
        "#[repr(C)]\n#[derive(Clone, Copy)]\n",
        "pub struct WjVal { pub tag: u32, pub i: i64, pub f: f64, pub ptr: *const u8, pub len: usize }\n",
        "#[repr(C)]\npub struct FfiString { pub ptr: *const u8, pub len: usize }\n",
        "fn wj_str(v: &WjVal) -> FfiString {\n",
        "    let bytes: Box<[u8]> = unsafe { std::slice::from_raw_parts(v.ptr, v.len) }.to_vec().into_boxed_slice();\n",
        "    let len = bytes.len();\n",
        "    FfiString { ptr: Box::into_raw(bytes) as *const u8, len }\n",
        "}\n",
        "#[no_mangle]\npub unsafe extern \"C\" fn __wj_free(ptr: *mut u8, len: usize) {\n",
        "    if !ptr.is_null() { drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len))); }\n",
        "}\n",
        "extern \"C\" {\n",
    ));
    for sig in sigs {
        let ps: Vec<String> = sig.params.iter().map(|(n, a)| format!("{}: {}", n, a.rust())).collect();
        let ret = if sig.ret == Abi::Unit { String::new() } else { format!(" -> {}", sig.ret.rust()) };
        s.push_str(&format!("    fn {}({}){};\n", sig.name, ps.join(", "), ret));
    }
    s.push_str("}\n");
    for sig in sigs {
        let args: Vec<String> = sig
            .params
            .iter()
            .enumerate()
            .map(|(i, (_, a))| match a {
                Abi::Int(t) => format!("a[{}].i as {}", i, t),
                Abi::Float(t) => format!("a[{}].f as {}", i, t),
                Abi::Bool => format!("a[{}].i != 0", i),
                Abi::Str => format!("wj_str(&a[{}])", i),
                Abi::Unit => "()".into(),
                Abi::OutInt(_) | Abi::OutFloat(_) | Abi::OutBool => format!("&mut o{}", i),
            })
            .collect();
        // an out-parameter: a local the callee writes through, stored back into the argument afterwards
        let mut pre = String::new();
        let mut post = String::new();
        for (i, (_, a)) in sig.params.iter().enumerate() {
            match a {
                Abi::OutInt(t) => {
                    pre.push_str(&format!("    let mut o{i}: {t} = a[{i}].i as {t};\n"));
                    post.push_str(&format!("    a[{i}].i = o{i} as i64;\n"));
                }
                Abi::OutFloat(t) => {
                    pre.push_str(&format!("    let mut o{i}: {t} = a[{i}].f as {t};\n"));
                    post.push_str(&format!("    a[{i}].f = o{i} as f64;\n"));
                }
                Abi::OutBool => {
                    pre.push_str(&format!("    let mut o{i}: bool = a[{i}].i != 0;\n"));
                    post.push_str(&format!("    a[{i}].i = o{i} as i64;\n"));
                }
                _ => {}
            }
        }
        let (tag, fields) = match sig.ret {
            Abi::Unit | Abi::OutInt(_) | Abi::OutFloat(_) | Abi::OutBool => (0, "i: 0, f: 0.0, ptr: std::ptr::null(), len: 0"),
            Abi::Int(_) => (1, "i: r as i64, f: 0.0, ptr: std::ptr::null(), len: 0"),
            Abi::Float(_) => (2, "i: 0, f: r as f64, ptr: std::ptr::null(), len: 0"),
            Abi::Bool => (3, "i: r as i64, f: 0.0, ptr: std::ptr::null(), len: 0"),
            Abi::Str => (4, "i: 0, f: 0.0, ptr: r.ptr, len: r.len"),
        };
        s.push_str(&format!(
            "#[no_mangle]\n#[allow(unused_variables, clippy::unit_arg)]\npub unsafe extern \"C\" fn __wj_shim_{name}(args: *mut WjVal, n: usize, out: *mut WjVal) -> i32 {{\n    if n != {n} {{ return 1; }}\n    let a = std::slice::from_raw_parts_mut(args as *mut WjVal, n);\n{pre}    let r = {name}({args});\n{post}    *out = WjVal {{ tag: {tag}, {fields} }};\n    0\n}}\n",
            name = sig.name,
            n = sig.params.len(),
            args = args.join(", "),
            pre = pre,
            post = post,
            tag = tag,
            fields = fields,
        ));
    }
    s
}

type Shim = unsafe extern "C" fn(*mut WjVal, usize, *mut WjVal) -> i32;
type Free = unsafe extern "C" fn(*mut u8, usize);

/// A loaded bridge library and the signatures it provides.
pub struct HostLib {
    #[cfg(not(target_arch = "wasm32"))]
    _lib: libloading::Library,
    shims: HashMap<String, (Shim, ExternSig)>,
    free: Free,
}

impl HostLib {
    /// Load `path` and resolve one shim per signature; a missing shim is an error naming the function.
    #[cfg(target_arch = "wasm32")]
    pub fn open(path: &std::path::Path, _sigs: &[ExternSig]) -> Result<HostLib, String> {
        Err(format!("cannot load host bridge {}: the browser playground loads no native code (ADR-0034)", path.display()))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(path: &std::path::Path, sigs: &[ExternSig]) -> Result<HostLib, String> {
        // SAFETY: the library is the bridge crate wj generated for exactly these signatures.
        let lib = unsafe { libloading::Library::new(path) }
            .map_err(|e| format!("cannot load host bridge {}: {}", path.display(), e))?;
        let mut shims = HashMap::new();
        for s in sigs {
            let sym = format!("__wj_shim_{}", s.name);
            // SAFETY: shim symbols have the `Shim` signature by construction (`shim_source`).
            let f: Shim = unsafe { lib.get::<Shim>(sym.as_bytes()) }
                .map(|f| *f)
                .map_err(|_| format!("host bridge has no shim for extern fn `{}`", s.name))?;
            shims.insert(s.name.clone(), (f, s.clone()));
        }
        // SAFETY: `__wj_free` is emitted by `shim_source` with the `Free` signature.
        let free: Free = unsafe { lib.get::<Free>(b"__wj_free") }.map(|f| *f).map_err(|e| format!("host bridge: {}", e))?;
        Ok(HostLib { _lib: lib, shims, free })
    }

    pub fn has(&self, name: &str) -> bool {
        self.shims.contains_key(name)
    }
}

impl Interpreter {
    /// True when a loaded host library provides `extern fn name`.
    /// Can anything run this `extern fn`: the host bridge, the crate host, or the C library (a scalar signature whose symbol
    /// exists). The one predicate behind both the load warning and the call's trap.
    pub(crate) fn extern_served(&self, name: &str, sig: Option<&ExternSig>) -> bool {
        self.has_host_fn(name) || self.crate_host.as_ref().is_some_and(|h| h.extern_path(name).is_some()) || sig.is_some_and(super::c_library::callable)
    }

    /// The static warning for each `extern fn` the load preflight found unserved, one line each (empty when all are served).
    /// The run goes on (predictions warn, never refuse) and the call traps with the same `ffi.extern_fn` diagnostic if it
    /// executes. Every loader prints it (`run_entry`, the debugger session, code mode); a machine-readable run
    /// (`--error-format json`) keeps stderr to the trap's own report.
    pub(crate) fn unbridged_extern_warnings(&self) -> String {
        let mut out = String::new();
        for (name, e) in &self.unbridged_externs {
            let at = e.span.as_ref().map(|s| format!("\n  --> {}", s)).unwrap_or_default();
            out.push_str(&format!("warning[ffi.extern_fn]: `extern fn {name}` is not served by a host bridge, crate host or C library; the call fails if it runs{at}\n"));
        }
        out
    }

    pub(crate) fn has_host_fn(&self, name: &str) -> bool {
        self.host.as_ref().is_some_and(|h| h.has(name))
    }

    /// Attach a bridge library (before loading the program, so the preflight sees it).
    pub fn attach_host(&mut self, lib: HostLib) {
        self.host = Some(Rc::new(lib));
    }

    /// Call `extern fn name` through the bridge.
    pub(crate) fn call_host(&mut self, name: &str, args: Vec<Value>) -> R {
        self.cap_gate_ffi(name)?;
        let Some(host) = self.host.clone() else {
            return Err(unsupported(format!("extern function `{}`", name)));
        };
        let Some((shim, sig)) = host.shims.get(name) else {
            return Err(unsupported(format!("extern function `{}` (not provided by the host bridge)", name)));
        };
        if args.len() != sig.params.len() {
            return Err(semantic(format!("extern fn `{}` takes {} arguments, got {}", name, sig.params.len(), args.len())));
        }
        let mut keep: Vec<Rc<String>> = Vec::new();
        let mut vals = Vec::with_capacity(args.len());
        // the variable behind each out-parameter, written once the call returns
        let mut outs: Vec<(usize, super::value::Place)> = Vec::new();
        for (idx, (a, (pname, abi))) in args.into_iter().zip(&sig.params).enumerate() {
            if matches!(abi, Abi::OutInt(_) | Abi::OutFloat(_) | Abi::OutBool) {
                let Value::Ref(place) = &a else {
                    return Err(semantic(format!("extern fn `{}`: argument `{}` must be a `&mut` place (write `&mut x`)", name, pname)));
                };
                let place = (**place).clone();
                if let Some((other, _)) = outs.iter().find(|(_, o)| aliases(o, &place)) {
                    return Err(semantic(format!(
                        "extern fn `{}`: arguments `{}` and `{}` borrow the same variable mutably; pass distinct variables (ADR-0023 Amendment 1)",
                        name, sig.params[*other].0, pname
                    )));
                }
                outs.push((idx, place));
            }
            let a = super::place::deref_value(a)?;
            check_out_type(name, pname, abi, &a)?;
            let mut v = WjVal::zero();
            match (abi, &a) {
                (Abi::Int(_) | Abi::OutInt(_), Value::Int(n, _)) => {
                    v.tag = 1;
                    v.i = *n as i64;
                }
                (Abi::Float(_) | Abi::OutFloat(_), Value::Float(x, _)) => {
                    v.tag = 2;
                    v.f = *x;
                }
                (Abi::Bool | Abi::OutBool, Value::Bool(b)) => {
                    v.tag = 3;
                    v.i = *b as i64;
                }
                (Abi::Str, Value::Str(s)) => {
                    v.tag = 4;
                    v.ptr = s.as_ptr();
                    v.len = s.len();
                    keep.push(s.clone());
                }
                _ => return Err(semantic(format!("extern fn `{}`: argument `{}` is a {}", name, pname, a.type_name()))),
            }
            vals.push(v);
        }
        let mut out = WjVal::zero();
        // SAFETY: the shim reads `vals.len()` values (strings borrowed from `keep`, alive here) and writes `out`.
        let rc = unsafe { shim(vals.as_mut_ptr(), vals.len(), &mut out) };
        drop(keep);
        if rc != 0 {
            return Err(semantic(format!("host bridge rejected the call to `{}`", name)));
        }
        for (idx, place) in outs {
            let (v, kept) = (&vals[idx], &sig.params[idx].1);
            let new = match kept {
                Abi::OutInt(t) => {
                    let ty = int_ty(t);
                    Value::Int(ty.wrap(v.i as i128), ty)
                }
                Abi::OutFloat(t) => Value::Float(v.f, if *t == "f32" { FloatTy::F32 } else { FloatTy::F64 }),
                _ => Value::Bool(v.i != 0),
            };
            place.write(new)?;
        }
        Ok(match sig.ret {
            Abi::Unit | Abi::OutInt(_) | Abi::OutFloat(_) | Abi::OutBool => Value::Unit,
            Abi::Int(t) => Value::Int(out.i as i128, int_ty(t)),
            Abi::Float(t) => Value::Float(out.f, if t == "f32" { FloatTy::F32 } else { FloatTy::F64 }),
            Abi::Bool => Value::Bool(out.i != 0),
            Abi::Str => {
                // SAFETY: the shim returned an owned boxed byte slice; copy it, then free it in the library.
                let s = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(out.ptr, out.len)).into_owned() };
                unsafe { (host.free)(out.ptr as *mut u8, out.len) };
                Value::str(s)
            }
        })
    }
}

/// An out-parameter writes back into the caller's variable, so that variable must already have the declared type.
fn check_out_type(name: &str, pname: &str, abi: &Abi, a: &Value) -> R<()> {
    match (abi, a) {
        (Abi::OutInt(t), Value::Int(_, ty)) if *ty != IntTy::Lit && *ty != int_ty(t) => Err(semantic(format!(
            "extern fn `{}`: argument `{}` is a {} variable but the parameter is `&mut {}`; declare the variable as {}",
            name, pname, ty.name(), t, t
        ))),
        (Abi::OutFloat(t), Value::Float(_, fty)) if *fty != FloatTy::Lit && *fty != if *t == "f32" { FloatTy::F32 } else { FloatTy::F64 } => Err(semantic(format!(
            "extern fn `{}`: argument `{}` is a float variable of another width than the parameter `&mut {}`; declare the variable as {}",
            name, pname, t, t
        ))),
        _ => Ok(()),
    }
}

/// Two `&mut` places overlap when they share a variable and one path is a prefix of the other.
fn aliases(a: &super::value::Place, b: &super::value::Place) -> bool {
    if !Rc::ptr_eq(&a.slot, &b.slot) {
        return false;
    }
    a.path.iter().zip(&b.path).all(|(x, y)| format!("{:?}", x) == format!("{:?}", y))
}

fn int_ty(t: &str) -> IntTy {
    match t {
        "i8" => IntTy::I8,
        "i16" => IntTy::I16,
        "i32" => IntTy::I32,
        "u8" => IntTy::U8,
        "u16" => IntTy::U16,
        "u32" => IntTy::U32,
        "u64" => IntTy::U64,
        "usize" => IntTy::Usize,
        "isize" => IntTy::Isize,
        _ => IntTy::I64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Type;

    #[test]
    fn shims_mirror_the_compiled_extern_signatures() {
        let sigs = vec![
            ExternSig { name: "add".into(), params: vec![("a".into(), Abi::Int("i64")), ("b".into(), Abi::Int("i64"))], ret: Abi::Int("i64") },
            ExternSig { name: "greet".into(), params: vec![("n".into(), Abi::Str)], ret: Abi::Str },
        ];
        let s = shim_source(&sigs);
        assert!(s.contains("fn add(a: i64, b: i64) -> i64;"), "{s}");
        assert!(s.contains("fn greet(n: FfiString) -> FfiString;"), "{s}");
        assert!(s.contains("pub unsafe extern \"C\" fn __wj_shim_greet"));
    }

    #[test]
    fn a_mut_scalar_is_an_out_parameter_the_shim_writes_back() {
        let sigs = vec![ExternSig { name: "bump".into(), params: vec![("n".into(), Abi::OutInt("i32")), ("by".into(), Abi::Int("i32"))], ret: Abi::Unit }];
        let s = shim_source(&sigs);
        assert!(s.contains("fn bump(n: *mut i32, by: i32);"), "{s}");
        assert!(s.contains("let mut o0: i32 = a[0].i as i32;"), "{s}");
        assert!(s.contains("bump(&mut o0, a[1].i as i32)"), "{s}");
        assert!(s.contains("a[0].i = o0 as i64;"), "{s}");
    }

    #[test]
    fn mut_and_raw_mut_scalars_map_to_out_abis_and_shared_refs_do_not() {
        let i = Box::new(Type::Int32);
        assert_eq!(abi_of(Some(&Type::MutableReference(i.clone()))), Ok(Abi::OutInt("i32")));
        assert_eq!(abi_of(Some(&Type::RawPointer { mutable: true, pointee: i.clone() })), Ok(Abi::OutInt("i32")));
        assert!(abi_of(Some(&Type::Reference(i))).is_err());
    }

    #[test]
    fn a_pointer_return_type_is_refused() {
        let t = Type::MutableReference(Box::new(Type::Int32));
        assert!(ret_abi_of(Some(&t)).is_err());
        assert!(ret_abi_of(Some(&Type::RawPointer { mutable: true, pointee: Box::new(Type::Int32) })).is_err());
        assert_eq!(ret_abi_of(Some(&Type::Int32)), Ok(Abi::Int("i32")));
    }

    #[test]
    fn a_pointer_return_type_names_the_function() {
        let src = "extern fn give(n: int) -> &mut i32\nfn main() {}\n";
        let p = super::super::loader::parse_source(src, "t.wj").unwrap();
        let e = extern_signatures(&[&p]).unwrap_err();
        assert!(e.contains("extern fn `give`: return type"), "{e}");
    }

    #[test]
    fn an_int_variable_is_refused_for_a_narrower_out_parameter() {
        let e = check_out_type("bump", "n", &Abi::OutInt("i32"), &Value::Int(5, IntTy::I64)).unwrap_err();
        assert!(format!("{e:?}").contains("declare the variable as i32"), "{e:?}");
        assert!(check_out_type("bump", "n", &Abi::OutInt("i32"), &Value::Int(5, IntTy::I32)).is_ok());
        assert!(check_out_type("bump", "n", &Abi::OutInt("i32"), &Value::Int(5, IntTy::Lit)).is_ok());
        assert!(check_out_type("halve", "x", &Abi::OutFloat("f32"), &Value::Float(1.0, FloatTy::F64)).is_err());
    }

    #[test]
    fn two_borrows_of_one_variable_alias_and_distinct_variables_do_not() {
        use super::super::value::{Place, Proj};
        use std::cell::RefCell;
        let slot = Rc::new(RefCell::new(Value::Unit));
        let at = |slot: &Rc<RefCell<Value>>, path: Vec<Proj>| Place { slot: slot.clone(), path, guard: None };
        assert!(aliases(&at(&slot, vec![]), &at(&slot, vec![])));
        assert!(aliases(&at(&slot, vec![]), &at(&slot, vec![Proj::Field("a".into())])));
        assert!(!aliases(&at(&slot, vec![Proj::Field("a".into())]), &at(&slot, vec![Proj::Field("b".into())])));
        assert!(!aliases(&at(&slot, vec![]), &at(&Rc::new(RefCell::new(Value::Unit)), vec![])));
    }

    #[test]
    fn unbridgeable_types_are_named() {
        let src = "extern fn takes_vec(v: Vec<int>) -> int\nfn main() {}\n";
        let p = super::super::loader::parse_source(src, "t.wj").unwrap();
        let e = extern_signatures(&[&p]).unwrap_err();
        assert!(e.contains("extern fn `takes_vec`: parameter `v"), "{e}");
    }
}
