//! Rust source of the crate host: one binary per set of surfaced crates (ADR-0031).
//!
//! The host is a small `cargo` binary that depends on the project's crates, decodes one request at a time from
//! a pipe, calls the crate function the surface declares and encodes the result in the layout of `wire.rs`. Every
//! call runs under `catch_unwind`, so a crate panic is an error reply naming the function, not a dead pipe.
//! Parameters are decoded owned and borrowed for the call with `&`/`&mut`, which deref-coerces exactly as the
//! compiled build's call sites do (`&String` to `&str`, `&Vec<T>` to `&[T]`); `&mut` parameters are sent back.
//! The declared return type is written on the binding (`let r: usize = ..`), so a surface that disagrees with the
//! crate fails the host build the same way it fails the compiled build.
//! A value struct is built with a struct literal and taken apart field by field, each line marked
//! `// wj-field crate::Type.field`: a surface field whose name or type differs from the crate's fails the host build on
//! that line, and the build error names the field (`crate_host_build`).

use super::sig::{CrateFnSig, Pass, WireTy};

/// Bumped whenever the generated host or the wire layout changes (part of the cache key).
pub const GENERATOR_VERSION: u32 = 4;

/// The Rust type a parameter is decoded into.
pub fn rust_type(t: &WireTy) -> String {
    match t {
        WireTy::Unit => "()".into(),
        WireTy::Int(n) | WireTy::Float(n) => n.to_string(),
        WireTy::Bool => "bool".into(),
        WireTy::Char => "char".into(),
        WireTy::Str => "String".into(),
        WireTy::Vec(e) => format!("Vec<{}>", rust_type(e)),
        WireTy::Option(e) => format!("Option<{}>", rust_type(e)),
        WireTy::Result(a, b) => format!("Result<{}, {}>", rust_type(a), rust_type(b)),
        WireTy::Tuple(ts) => format!("({},)", ts.iter().map(rust_type).collect::<Vec<_>>().join(", ")),
        WireTy::Handle(q) | WireTy::Struct { name: q, .. } => format!("::{q}"),
    }
}

/// Calls `f` on `t` and on every type inside it (value struct fields included).
fn walk(t: &WireTy, f: &mut dyn FnMut(&WireTy)) {
    f(t);
    match t {
        WireTy::Vec(e) | WireTy::Option(e) => walk(e, f),
        WireTy::Result(a, b) => {
            walk(a, f);
            walk(b, f);
        }
        WireTy::Tuple(ts) => ts.iter().for_each(|t| walk(t, f)),
        WireTy::Struct { fields, .. } => fields.iter().for_each(|(_, t)| walk(t, f)),
        _ => {}
    }
}

fn walk_sigs(sigs: &[CrateFnSig], f: &mut dyn FnMut(&WireTy)) {
    for s in sigs {
        s.params.iter().for_each(|(_, _, t)| walk(t, f));
        walk(&s.ret, f);
    }
}

/// The value struct fields a failed host build points at (`crate::Type.field`, sorted, each once): the lines the
/// compiler's errors name in `src/main.rs` that carry a `// wj-field` marker, and markers its snippets quote.
pub fn disagreeing_fields(source: &str, stderr: &str) -> Vec<String> {
    const MARK: &str = "// wj-field ";
    let lines: Vec<&str> = source.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut add = |line: &str| {
        if let Some(i) = line.find(MARK) {
            let f = line[i + MARK.len()..].split_whitespace().next().unwrap_or("");
            if !f.is_empty() && !out.iter().any(|o| o == f) {
                out.push(f.to_string());
            }
        }
    };
    for e in stderr.lines() {
        add(e);
        for at in ["src/main.rs:", "src\\main.rs:"] {
            if let Some(i) = e.find(at) {
                let n: String = e[i + at.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Some(l) = n.parse::<usize>().ok().and_then(|n| lines.get(n.wrapping_sub(1))) {
                    add(l);
                }
            }
        }
    }
    out.sort();
    out
}

/// Every value struct a signature mentions, directly or inside another type, by crate path (sorted, each once).
pub fn value_structs(sigs: &[CrateFnSig]) -> Vec<(String, Vec<(String, WireTy)>)> {
    let mut out: Vec<(String, Vec<(String, WireTy)>)> = Vec::new();
    walk_sigs(sigs, &mut |t| {
        if let WireTy::Struct { name, fields } = t {
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), fields.clone()));
            }
        }
    });
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The `impl Wire` of a value struct: a tuple of its fields in declaration order (tag 11, count, fields). Decoding
/// builds the Rust struct with a literal and encoding reads each field, so a surface whose fields are not the crate's
/// (a name, a type, a missing or private field) fails the host build on the marked line.
fn value_struct_impl(q: &str, fields: &[(String, WireTy)]) -> String {
    let mut enc = String::new();
    let mut dec = String::new();
    for (f, t) in fields {
        let ty = rust_type(t);
        enc.push_str(&format!("        <{ty} as Wire>::enc(self.{f}, o); // wj-field {q}.{f}\n"));
        dec.push_str(&format!("            {f}: <{ty} as Wire>::dec(i)?, // wj-field {q}.{f}\n"));
    }
    let n = fields.len();
    format!(
        "impl Wire for ::{q} {{\n    fn enc(self, o: &mut Vec<u8>) {{\n        o.push(11);\n        put32(o, {n});\n{enc}    }}\n    fn dec(i: &mut &[u8]) -> Result<Self, String> {{\n        tag(i, 11, {q:?})?;\n        if get32(i)? != {n} {{\n            return Err(format!(\"{q}: expected {n} fields\"));\n        }}\n        Ok(::{q} {{\n{dec}        }})\n    }}\n}}\n"
    )
}

/// The `Wire` trait and the pipe loop, shared by every host.
const RUNTIME: &str = include_str!("host_runtime.in");

/// Every opaque crate type a signature mentions (`ctr::Counter`), sorted.
pub fn handle_types(sigs: &[CrateFnSig]) -> Vec<String> {
    let mut out = Vec::new();
    walk_sigs(sigs, &mut |t| {
        if let WireTy::Handle(q) = t {
            out.push(q.clone());
        }
    });
    out.sort();
    out.dedup();
    out
}

/// The host's `main.rs` for `sigs`; `key` is the cache key the host announces when it starts.
pub fn host_source(key: &str, sigs: &[CrateFnSig]) -> String {
    let mut s = format!(
        "// generated by wj (crate host, ADR-0031, generator {GENERATOR_VERSION}). Do not edit.\n#![allow(unused_mut, unused_variables, clippy::all)]\nconst KEY: &str = {key:?};\n"
    );
    s.push_str(RUNTIME);
    // an opaque value crosses as a handle: encoding moves it into the table, decoding (by value) takes it out
    for q in handle_types(sigs) {
        s.push_str(&format!(
            "impl Wire for ::{q} {{\n    fn enc(self, o: &mut Vec<u8>) {{\n        o.push(12);\n        o.extend_from_slice(&hput(self).to_le_bytes());\n    }}\n    fn dec(i: &mut &[u8]) -> Result<Self, String> {{\n        htake(hid(i)?)\n    }}\n}}\n"
        ));
    }
    // a value struct crosses as its fields (ADR-0031 "Value structs"): no table, no release
    for (q, fields) in value_structs(sigs) {
        s.push_str(&value_struct_impl(&q, &fields));
    }
    s.push_str("\nfn call(name: &str, i: &mut &[u8], o: &mut Vec<u8>) -> Result<(), String> {\n    match name {\n");
    s.push_str("        \"__wj_release\" => {\n            let ids: Vec<u64> = Wire::dec(i)?;\n            hrelease(ids);\n            put32(o, 1);\n            ().enc(o);\n            Ok(())\n        }\n");
    for f in sigs {
        s.push_str(&format!("        {:?} => {{\n", f.path()));
        let mut args = Vec::new();
        let mut outs = Vec::new();
        let mut borrowed = Vec::new();
        for (k, (_, pass, t)) in f.params.iter().enumerate() {
            let borrowed_handle = matches!(t, WireTy::Handle(_)) && *pass != Pass::Owned;
            if borrowed_handle {
                // the id now, the value after every argument decoded (a failed decode loses nothing)
                s.push_str(&format!("            let h{k} = hid(i)?;\n"));
                borrowed.push((k, rust_type(t)));
            } else {
                s.push_str(&format!("            let mut a{k}: {} = Wire::dec(i)?;\n", rust_type(t)));
            }
            args.push(match pass {
                Pass::Owned => format!("a{k}"),
                Pass::Borrow => format!("&a{k}"),
                Pass::BorrowMut => {
                    if !borrowed_handle {
                        outs.push(format!("a{k}"));
                    }
                    format!("&mut a{k}")
                }
            });
        }
        for (k, ty) in &borrowed {
            s.push_str(&format!("            let mut a{k}: {ty} = htake(h{k})?;\n"));
        }
        let callee = f.call.clone().unwrap_or_else(|| format!("::{}::{}", f.krate, f.name));
        s.push_str(&format!("            let r: {} = {callee}({});\n", rust_type(&f.ret), args.join(", ")));
        for (k, _) in &borrowed {
            s.push_str(&format!("            hrestore(h{k}, a{k});\n"));
        }
        s.push_str(&format!("            put32(o, {});\n            r.enc(o);\n", 1 + outs.len()));
        for a in outs {
            s.push_str(&format!("            {a}.enc(o);\n"));
        }
        s.push_str("            Ok(())\n        }\n");
    }
    s.push_str("        _ => Err(format!(\"the crate host has no function `{name}`\")),\n    }\n}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(name: &str, params: Vec<(Pass, WireTy)>, ret: WireTy) -> CrateFnSig {
        CrateFnSig {
            krate: "demo".into(),
            name: name.into(),
            params: params.into_iter().enumerate().map(|(i, (p, t))| (format!("p{i}"), p, t)).collect(),
            ret,
            effects: None,
            bytes_or_str: Vec::new(),
            call: None,
            ffi: None,
        }
    }

    #[test]
    fn shims_borrow_as_the_compiled_call_sites_do() {
        let s = host_source(
            "k1",
            &[
                sig("lev", vec![(Pass::Borrow, WireTy::Str), (Pass::Borrow, WireTy::Str)], WireTy::Int("usize")),
                sig("fill", vec![(Pass::BorrowMut, WireTy::Vec(Box::new(WireTy::Int("i64")))), (Pass::Owned, WireTy::Int("u8"))], WireTy::Unit),
                sig("split", vec![(Pass::Borrow, WireTy::Str)], WireTy::Option(Box::new(WireTy::Vec(Box::new(WireTy::Str))))),
            ],
        );
        assert!(s.contains("const KEY: &str = \"k1\";"));
        assert!(s.contains("let r: usize = ::demo::lev(&a0, &a1);\n            put32(o, 1);"), "{s}");
        assert!(s.contains("let mut a0: Vec<i64> = Wire::dec(i)?;"), "{s}");
        assert!(s.contains("let r: () = ::demo::fill(&mut a0, a1);\n            put32(o, 2);\n            r.enc(o);\n            a0.enc(o);"), "{s}");
        assert!(s.contains("let r: Option<Vec<String>> = ::demo::split(&a0);"), "{s}");
        assert!(s.contains("\"demo::split\" => {"));
    }

    #[test]
    fn handles_are_taken_after_decoding_and_restored_after_the_call() {
        let h = WireTy::Handle("demo::Counter".into());
        let s = host_source(
            "k",
            &[
                sig("Counter::new", vec![(Pass::Owned, WireTy::Int("i64"))], h.clone()),
                sig("Counter::bump", vec![(Pass::BorrowMut, h.clone()), (Pass::Borrow, WireTy::Str)], WireTy::Int("i64")),
            ],
        );
        assert!(s.contains("impl Wire for ::demo::Counter {"), "{s}");
        assert!(s.contains("let r: ::demo::Counter = ::demo::Counter::new(a0);"), "{s}");
        let bump = "let h0 = hid(i)?;\n            let mut a1: String = Wire::dec(i)?;\n            let mut a0: ::demo::Counter = htake(h0)?;\n            let r: i64 = ::demo::Counter::bump(&mut a0, &a1);\n            hrestore(h0, a0);\n            put32(o, 1);";
        assert!(s.contains(bump), "{s}");
        assert!(s.contains("\"__wj_release\" => {"));
        assert_eq!(handle_types(&[sig("f", vec![], WireTy::Option(Box::new(h)))]), ["demo::Counter"]);
    }

    #[test]
    fn a_package_function_calls_its_own_callee() {
        let mut f = sig("extern::demo_bits", vec![(Pass::Owned, WireTy::Int("u64"))], WireTy::Float("f64"));
        f.call = Some("::wj_pkg_demo::__wj_extern::demo_bits".into());
        let s = host_source("k", &[f]);
        assert!(s.contains("\"demo::extern::demo_bits\" => {"), "{s}");
        assert!(s.contains("let r: f64 = ::wj_pkg_demo::__wj_extern::demo_bits(a0);"), "{s}");
    }

    #[test]
    fn value_structs_are_built_by_literal_and_read_by_field_in_declaration_order() {
        let pair = WireTy::Struct { name: "demo::Pair".into(), fields: vec![("a".into(), WireTy::Int("u32")), ("b".into(), WireTy::Str)] };
        let h = WireTy::Handle("demo::Counter".into());
        let nested = WireTy::Struct { name: "demo::Nested".into(), fields: vec![("p".into(), pair.clone()), ("v".into(), WireTy::Vec(Box::new(pair.clone()))), ("c".into(), h)] };
        let s = host_source("k", &[sig("f", vec![(Pass::Owned, nested)], WireTy::Option(Box::new(pair)))]);
        assert!(s.contains("impl Wire for ::demo::Pair {\n    fn enc(self, o: &mut Vec<u8>) {\n        o.push(11);\n        put32(o, 2);\n        <u32 as Wire>::enc(self.a, o); // wj-field demo::Pair.a\n        <String as Wire>::enc(self.b, o); // wj-field demo::Pair.b\n"), "{s}");
        assert!(s.contains("        Ok(::demo::Pair {\n            a: <u32 as Wire>::dec(i)?, // wj-field demo::Pair.a\n            b: <String as Wire>::dec(i)?, // wj-field demo::Pair.b\n        })"), "{s}");
        assert!(s.contains("            v: <Vec<::demo::Pair> as Wire>::dec(i)?, // wj-field demo::Nested.v\n"), "{s}");
        // a handle inside a value struct still gets its handle impl, and the struct is not a handle
        assert!(s.contains("impl Wire for ::demo::Counter {"), "{s}");
        assert_eq!(s.matches("impl Wire for ::demo::Pair {").count(), 1);
        assert_eq!(s.matches("hput(self)").count(), 1, "only the opaque type is a handle");
        assert!(s.contains("let r: Option<::demo::Pair> = ::demo::f(a0);"), "{s}");
    }

    fn point(q: &str, field: &str) -> WireTy {
        WireTy::Struct { name: q.into(), fields: vec![(field.into(), WireTy::Int("i32"))] }
    }

    fn host_of(sigs: Vec<CrateFnSig>) -> super::super::CrateHost {
        super::super::CrateHost::new(std::path::PathBuf::from("unused"), "k".into(), sigs)
    }

    #[test]
    fn two_crates_value_structs_with_one_short_name_and_different_fields_collide() {
        let h = host_of(vec![sig("f", vec![(Pass::Owned, point("a::Point", "x"))], WireTy::Unit), sig("g", vec![(Pass::Owned, point("b::Point", "y"))], WireTy::Unit)]);
        let m = h.value_collision().expect("a differing collision is reported");
        assert!(m.contains("`a::Point`") && m.contains("`b::Point`"), "{m}");
        // the same fields under one short name are not a different shape
        let same = host_of(vec![sig("f", vec![(Pass::Owned, point("a::Point", "x"))], WireTy::Unit), sig("g", vec![(Pass::Owned, point("b::Point", "x"))], WireTy::Unit)]);
        assert!(same.value_collision().is_none());
        // one struct used twice is no collision
        let once = host_of(vec![sig("f", vec![(Pass::Owned, point("a::Point", "x"))], point("a::Point", "x"))]);
        assert!(once.value_collision().is_none());
    }

    #[test]
    fn a_program_struct_with_a_crate_value_structs_name_and_other_fields_is_a_conflict() {
        let mut it = crate::interpreter::Interpreter::new();
        it.attach_crate_host(host_of(vec![sig("f", vec![(Pass::Owned, point("a::Point", "x"))], WireTy::Unit)]));
        assert!(it.value_struct_conflict().is_none());
        let def = it.structs.remove("Point").expect("the crate value struct is registered");
        let other = crate::interpreter::engine::StructDef {
            module: 0,
            fields: def.fields.clone(),
            rc_name: def.rc_name.clone(),
            rc_fields: vec![std::rc::Rc::<str>::from("y")].into(),
            tuple: false,
            copy: false,
            wire: def.wire.clone(),
            allow_unknown: false,
        };
        it.structs.insert("Point".to_string(), other);
        let m = it.value_struct_conflict().expect("other fields under the crate struct's name conflict");
        assert!(m.contains("`Point`") && m.contains("`a::Point`"), "{m}");
        it.structs.insert("Point".to_string(), def);
        assert!(it.value_struct_conflict().is_none());
    }

    #[test]
    fn a_failed_build_names_the_value_struct_fields_it_points_at() {
        let src = "fn main() {}\n    a: <u32 as Wire>::dec(i)?, // wj-field fx::Pair.a\n    <String as Wire>::enc(self.bb, o); // wj-field fx::Pair.bb\n";
        let err = "error[E0609]: no field `bb` on type `Pair`\n --> src/main.rs:3:31\nerror[E0308]: mismatched types\n  --> src/main.rs:2:8\n --> src/main.rs:1:1\n";
        assert_eq!(disagreeing_fields(src, err), ["fx::Pair.a", "fx::Pair.bb"]);
        // a quoted snippet is enough when the location is not in the generated file
        assert_eq!(disagreeing_fields("", "3 | x: <u8 as Wire>::dec(i)?, // wj-field fx::Big.h\n"), ["fx::Big.h"]);
        assert!(disagreeing_fields(src, "error: linking failed\n").is_empty());
    }

    #[test]
    fn tuple_types_keep_the_trailing_comma() {
        assert_eq!(rust_type(&WireTy::Tuple(vec![WireTy::Char])), "(char,)");
        assert_eq!(rust_type(&WireTy::Result(Box::new(WireTy::Unit), Box::new(WireTy::Str))), "Result<(), String>");
    }
}
