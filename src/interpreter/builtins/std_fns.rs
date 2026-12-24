//! Free functions, associated functions of builtin types, constants, and native `std` modules
//! (`std::fs`, `std::env`, `std::process`, `std::io`, `std::time`, `std::mem`, `std::cmp`).

use super::*;
use crate::interpreter::error::Ctl;
use crate::interpreter::error::{ErrorKind, RuntimeError};
use std::collections::BTreeMap;

fn call(it: &mut Interpreter, f: &Value, args: Vec<Value>) -> R {
    it.call_value(f, args)
}

fn strukt(name: &str, fields: Vec<(&str, Value)>) -> Value {
    Value::Struct(Rc::new(StructVal {
        name: Rc::from(name),
        fields: fields.into_iter().map(|(n, v)| (Rc::from(n), v)).collect(),
        copy: false,
        uid: 0,
    }))
}

/// The one place the interpreter reads the host environment on a program's behalf.
pub(crate) fn host_var(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|e| e.to_string())
}


fn io_err(e: std::io::Error) -> Value {
    Value::err(Value::str(e.to_string()))
}

pub fn register(r: &mut Registry) {
    // print/println/eprint/eprintln/panic/assert/assert_eq/assert_ne/todo/unreachable/debug are
    // language intrinsics (`crate::intrinsics::Intrinsic`), evaluated in `interpreter/intrinsics.rs`.
    r.func("format", |it, a| Ok(Value::str(it.format_args(&a)?)));

    // ----- constructors -----
    r.func("Some", |_, a| Ok(Value::some(arg(&a, 0, "Some")?)));
    r.func("Ok", |_, a| Ok(Value::ok(a.first().cloned().map(super::super::place::deref_value).transpose()?.unwrap_or(Value::Unit))));
    r.func("Err", |_, a| Ok(Value::err(arg(&a, 0, "Err")?)));
    r.add_const("None", Value::none());
    r.add_const("Ordering::Less", ordering(std::cmp::Ordering::Less));
    r.add_const("Ordering::Equal", ordering(std::cmp::Ordering::Equal));
    r.add_const("Ordering::Greater", ordering(std::cmp::Ordering::Greater));
    for n in ["Box::new", "Cow::Borrowed", "Cow::Owned", "identity", "convert::identity"] {
        r.func(n, |_, a| arg(&a, 0, "new"));
    }
    r.func("drop", |_, _| Ok(Value::Unit));
    r.func("Vec::new", |_, _| Ok(Value::vec(vec![])));
    r.func("Vec::with_capacity", |_, _| Ok(Value::vec(vec![])));
    r.func("VecDeque::new", |_, _| Ok(Value::vec(vec![])));
    r.func("VecDeque::with_capacity", |_, _| Ok(Value::vec(vec![])));
    r.func("Vec::from", |it, a| {
        let x = arg(&a, 0, "Vec::from")?;
        Ok(match x {
            Value::Str(s) => Value::vec(s.bytes().map(|b| Value::Int(b as i128, IntTy::U8)).collect()),
            other => Value::vec(it.to_items(other)?),
        })
    });
    r.func("VecDeque::from", |it, a| Ok(Value::vec(it.to_items(arg(&a, 0, "from")?)?)));
    r.func("String::new", |_, _| Ok(Value::str("")));
    r.func("String::with_capacity", |_, _| Ok(Value::str("")));
    r.func("String::from", |it, a| Ok(Value::str(it.display_string(&arg(&a, 0, "String::from")?)?)));
    r.func("string::from", |it, a| Ok(Value::str(it.display_string(&arg(&a, 0, "string::from")?)?)));
    for n in ["HashMap::new", "HashMap::with_capacity"] {
        r.func(n, |_, _| Ok(Value::hash_map(BTreeMap::new())));
    }
    for n in ["BTreeMap::new", "BTreeMap::with_capacity"] {
        r.func(n, |_, _| Ok(Value::btree_map(BTreeMap::new())));
    }
    for n in ["HashSet::new", "HashSet::with_capacity"] {
        r.func(n, |_, _| Ok(Value::hash_set(BTreeMap::new())));
    }
    r.func("BTreeSet::new", |_, _| Ok(Value::btree_set(BTreeMap::new())));
    r.func("HashMap::from", |it, a| super::seq::collect_into(it.to_items(arg(&a, 0, "from")?)?, Some(&crate::parser::Type::Custom("HashMap".into()))));
    r.func("BTreeMap::from", |it, a| super::seq::collect_into(it.to_items(arg(&a, 0, "from")?)?, Some(&crate::parser::Type::Custom("BTreeMap".into()))));
    r.func("HashSet::from", |it, a| super::seq::collect_into(it.to_items(arg(&a, 0, "from")?)?, Some(&crate::parser::Type::Custom("HashSet".into()))));
    r.func("BTreeSet::from", |it, a| super::seq::collect_into(it.to_items(arg(&a, 0, "from")?)?, Some(&crate::parser::Type::Custom("BTreeSet".into()))));
    for t in ["Vec", "String", "HashMap", "HashSet", "BTreeMap", "BTreeSet", "VecDeque", "Option", "Result", "Box", "Rc", "Arc", "char", "bool", "str"] {
        r.type_name(t);
    }
    for t in ["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "int", "uint", "float"] {
        r.type_name(t);
    }

    // ----- std::cmp / std::mem -----
    r.func("cmp::min", |_, a| {
        let (x, y) = (arg(&a, 0, "min")?, arg(&a, 1, "min")?);
        Ok(if y.structural_cmp(&x) == std::cmp::Ordering::Less { y } else { x })
    });
    r.func("cmp::max", |_, a| {
        let (x, y) = (arg(&a, 0, "max")?, arg(&a, 1, "max")?);
        Ok(if y.structural_cmp(&x) == std::cmp::Ordering::Less { x } else { y })
    });
    r.func("min", |_, a| {
        let (x, y) = (arg(&a, 0, "min")?, arg(&a, 1, "min")?);
        Ok(if y.structural_cmp(&x) == std::cmp::Ordering::Less { y } else { x })
    });
    r.func("max", |_, a| {
        let (x, y) = (arg(&a, 0, "max")?, arg(&a, 1, "max")?);
        Ok(if y.structural_cmp(&x) == std::cmp::Ordering::Less { x } else { y })
    });
    r.func("mem::swap", |_, a| match (a.first(), a.get(1)) {
        (Some(Value::Ref(p)), Some(Value::Ref(q))) => {
            let (x, y) = (p.read()?, q.read()?);
            p.write(y)?;
            q.write(x)?;
            Ok(Value::Unit)
        }
        _ => Err(semantic("mem::swap needs two `&mut` arguments")),
    });
    r.func("mem::replace", |_, a| match (a.first(), a.get(1)) {
        (Some(Value::Ref(p)), Some(v)) => {
            let old = p.read()?;
            p.write(v.clone())?;
            Ok(old)
        }
        _ => Err(semantic("mem::replace needs a `&mut` argument")),
    });
    r.func("mem::take", |it, a| match a.first() {
        Some(Value::Ref(p)) => {
            let old = p.read()?;
            let d = it.default_like(&old)?;
            p.write(d)?;
            Ok(old)
        }
        _ => Err(semantic("mem::take needs a `&mut` argument")),
    });

    // ----- std::process / std::env / std::fs / std::io / std::time -----
    r.func("process::exit", |_, a| {
        let code = arg_int(&a, 0, "exit")? as i32;
        Err(RuntimeError::new(ErrorKind::Exit(code), format!("exit({})", code)).into())
    });
    r.func("env::args", |it, _| {
        let mut v = vec![Value::str("wj-interpreted")];
        v.extend(it.args.iter().cloned().map(Value::str));
        // a Vec like the compiled runtime (`windjammer_runtime::env::args() -> Vec<String>`): indexable, `.len()`
        Ok(Value::vec(v))
    });
    r.func("env::var", |_, a| {
        let n = arg_str(&a, 0, "env::var")?;
        Ok(match host_var(&n) {
            Ok(v) => Value::ok(Value::str(v)),
            Err(e) => Value::err(Value::str(e)),
        })
    });
    // `std::env` (Windjammer API): get/get_or/set/remove/current_dir/home_dir/temp_dir
    r.func("env::get", |_, a| Ok(Value::option(host_var(&arg_str(&a, 0, "get")?).ok().map(Value::str))));
    r.func("env::get_or", |_, a| {
        Ok(Value::str(host_var(&arg_str(&a, 0, "get_or")?).unwrap_or_else(|_| arg_str(&a, 1, "get_or").map(|s| (*s).clone()).unwrap_or_default())))
    });
    r.func("env::set", |_, a| {
        std::env::set_var(arg_str(&a, 0, "set")?.as_str(), arg_str(&a, 1, "set")?.as_str());
        Ok(Value::Unit)
    });
    r.func("env::remove", |_, a| {
        std::env::remove_var(arg_str(&a, 0, "remove")?.as_str());
        Ok(Value::Unit)
    });
    // a Result, as the runtime's `current_dir() -> Result<String, String>`
    r.func("env::current_dir", |it, _| {
        Ok(match it.current_dir_io() {
            Ok(p) => Value::ok(Value::str(p.to_string_lossy().to_string())),
            Err(e) => Value::err(Value::str(e.to_string())),
        })
    });
    r.func("env::current_exe", |_, _| {
        Ok(match std::env::current_exe() {
            Ok(p) => Value::ok(Value::str(p.to_string_lossy().to_string())),
            Err(e) => Value::err(Value::str(e.to_string())),
        })
    });
    r.func("env::home_dir", |_, _| Ok(Value::option(host_var("HOME").ok().map(Value::str))));
    // a sandboxed test/REPL session has a private scratch directory (ADR-0021); everyone else gets the system one
    r.func("env::temp_dir", |it, _| Ok(Value::str(it.scratch_dir().unwrap_or_else(std::env::temp_dir).to_string_lossy().to_string())));
    r.func("fs::read_to_string", |it, a| {
        let p = arg_str(&a, 0, "fs::read_to_string")?;
        if crate::ir::effect_facts::grant::is_stdin(&p) {
            it.cap_decide(&crate::ir::effect_facts::EffectKind::FsRead, Some(&p))?;
            return Ok(match crate::ir::effect_facts::grant::read_stdin_string() {
                Ok(s) => Value::ok(Value::str(s)),
                Err(e) => io_err(e),
            });
        }
        let read = match it.cap_open_read(&p)? {
            Some(mut f) => {
                use std::io::Read;
                let mut s = String::new();
                f.read_to_string(&mut s).map(|_| s)
            }
            None => std::fs::read_to_string(&*p),
        };
        Ok(match read {
            Ok(s) => Value::ok(Value::str(s)),
            Err(e) => io_err(e),
        })
    });
    r.func("fs::write", |it, a| {
        let p = arg_str(&a, 0, "fs::write")?;
        let c = arg(&a, 1, "fs::write")?;
        let bytes: Vec<u8> = match c {
            Value::Str(s) => s.as_bytes().to_vec(),
            other => it.to_items(other)?.into_iter().filter_map(|v| if let Value::Int(n, _) = v { Some(n as u8) } else { None }).collect(),
        };
        Ok(match super::std_sys::write_gated(it, &p, &bytes, false)? {
            Ok(()) => Value::ok(Value::Unit),
            Err(e) => io_err(e),
        })
    });
    r.func("fs::remove_file", |it, a| {
        let p = arg_str(&a, 0, "fs::remove_file")?;
        Ok(match super::std_sys::entry_gated(it, &p, crate::ir::effect_facts::grant::EntryOp::RemoveFile)? {
            Ok(()) => Value::ok(Value::Unit),
            Err(e) => io_err(e),
        })
    });
    r.func("fs::create_dir_all", |it, a| {
        use crate::interpreter::caps::WriteOpen;
        let p = arg_str(&a, 0, "fs::create_dir_all")?;
        let r = match it.cap_dir_all(&p, crate::ir::effect_facts::grant::DirAllOp::Create)? {
            WriteOpen::Done | WriteOpen::Copied(_) | WriteOpen::File(_) => Ok(()),
            WriteOpen::Failed(e) => Err(e),
            WriteOpen::ByName => std::fs::create_dir_all(&*p),
        };
        Ok(match r {
            Ok(()) => Value::ok(Value::Unit),
            Err(e) => io_err(e),
        })
    });
    r.func("fs::exists", |_, a| Ok(Value::Bool(std::path::Path::new(&*arg_str(&a, 0, "fs::exists")?).exists())));
    r.func("io::stdin", |_, _| Ok(strukt("Stdin", vec![])));
    // Free-function forms the compiled runtime provides (`windjammer_runtime::io`).
    r.func("io::read_line", |_, _| {
        let mut line = String::new();
        Ok(match std::io::stdin().read_line(&mut line) {
            Ok(_) => Value::ok(Value::str(line.trim_end())),
            Err(e) => io_err(e),
        })
    });
    r.func("io::read_to_string", |_, _| {
        use std::io::Read;
        let mut buf = String::new();
        Ok(match std::io::stdin().read_to_string(&mut buf) {
            Ok(_) => Value::ok(Value::str(buf)),
            Err(e) => io_err(e),
        })
    });
    register_io_free_fns(r);
    r.pure(Kind::Struct, "read_line", |it, v, a| {
        if !matches!(v, Value::Struct(s) if &*s.name == "Stdin") {
            return Err(semantic("`read_line` is only available on stdin"));
        }
        // like a terminal-attached Rust program: a prompt printed before reading must be visible
        it.flush();
        let line = it.stdin_line().map_err(semantic)?;
        let n = line.len();
        if let Some(Value::Ref(p)) = a.first() {
            p.with_mut(|t| {
                if let Value::Str(s) = t {
                    Rc::make_mut(s).push_str(&line);
                }
                Ok(())
            })?;
        }
        Ok(Value::ok(Value::usize(n)))
    });
    let _ = call;
    register_std_modules(r);
}

fn f1(a: &[Value], what: &str) -> R<f64> {
    arg_f64(a, 0, what)
}

/// Native versions of the `std::math`, `std::strings`, `std::time` stubs plus `fs::append`.
fn register_std_modules(r: &mut Registry) {
    macro_rules! math1 {
        ($($name:literal => $f:expr),* $(,)?) => {$(
            r.func($name, |_, a| {
                let f: fn(f64) -> f64 = $f;
                Ok(Value::float(f(f1(&a, $name)?)))
            });
        )*};
    }
    math1! {
        "math::abs_f64" => |x| x.abs(), "math::sqrt" => |x| x.sqrt(), "math::cbrt" => |x| x.cbrt(),
        "math::round" => |x| x.round(), "math::floor" => |x| x.floor(), "math::ceil" => |x| x.ceil(),
        "math::trunc" => |x| x.trunc(), "math::sin" => |x| x.sin(), "math::cos" => |x| x.cos(),
        "math::tan" => |x| x.tan(), "math::asin" => |x| x.asin(), "math::acos" => |x| x.acos(),
        "math::atan" => |x| x.atan(), "math::sinh" => |x| x.sinh(), "math::cosh" => |x| x.cosh(),
        "math::tanh" => |x| x.tanh(), "math::exp" => |x| x.exp(), "math::exp2" => |x| x.exp2(),
        "math::ln" => |x| x.ln(), "math::log2" => |x| x.log2(), "math::log10" => |x| x.log10(),
        "math::signum" => |x| x.signum(), "math::to_radians" => |x| x.to_radians(),
        "math::to_degrees" => |x| x.to_degrees(),
    }
    r.func("math::abs_i64", |_, a| Ok(Value::Int(arg_int(&a, 0, "abs_i64")?.abs(), IntTy::I64)));
    r.func("math::pow", |_, a| Ok(Value::float(f1(&a, "pow")?.powf(arg_f64(&a, 1, "pow")?))));
    r.func("math::atan2", |_, a| Ok(Value::float(f1(&a, "atan2")?.atan2(arg_f64(&a, 1, "atan2")?))));
    r.func("math::hypot", |_, a| Ok(Value::float(f1(&a, "hypot")?.hypot(arg_f64(&a, 1, "hypot")?))));
    r.func("math::log", |_, a| Ok(Value::float(f1(&a, "log")?.ln() / arg_f64(&a, 1, "log")?.ln())));
    r.func("math::copysign", |_, a| Ok(Value::float(f1(&a, "copysign")?.copysign(arg_f64(&a, 1, "copysign")?))));
    r.func("math::fma", |_, a| Ok(Value::float(f1(&a, "fma")?.mul_add(arg_f64(&a, 1, "fma")?, arg_f64(&a, 2, "fma")?))));
    r.func("math::min_f64", |_, a| Ok(Value::float(f1(&a, "min_f64")?.min(arg_f64(&a, 1, "min_f64")?))));
    r.func("math::max_f64", |_, a| Ok(Value::float(f1(&a, "max_f64")?.max(arg_f64(&a, 1, "max_f64")?))));
    r.func("math::clamp_f64", |_, a| {
        Ok(Value::float(f1(&a, "clamp_f64")?.clamp(arg_f64(&a, 1, "clamp_f64")?, arg_f64(&a, 2, "clamp_f64")?)))
    });
    r.func("math::min_i64", |_, a| Ok(Value::Int(arg_int(&a, 0, "min_i64")?.min(arg_int(&a, 1, "min_i64")?), IntTy::I64)));
    r.func("math::max_i64", |_, a| Ok(Value::Int(arg_int(&a, 0, "max_i64")?.max(arg_int(&a, 1, "max_i64")?), IntTy::I64)));
    r.func("math::clamp_i64", |_, a| {
        Ok(Value::Int(arg_int(&a, 0, "clamp_i64")?.clamp(arg_int(&a, 1, "clamp_i64")?, arg_int(&a, 2, "clamp_i64")?), IntTy::I64))
    });
    r.func("math::is_nan", |_, a| Ok(Value::Bool(f1(&a, "is_nan")?.is_nan())));
    r.func("math::is_infinite", |_, a| Ok(Value::Bool(f1(&a, "is_infinite")?.is_infinite())));
    r.func("math::is_finite", |_, a| Ok(Value::Bool(f1(&a, "is_finite")?.is_finite())));

    // std::strings: free-function forms of the String methods
    r.func("strings::to_upper", |_, a| Ok(Value::str(arg_str(&a, 0, "to_upper")?.to_uppercase())));
    r.func("strings::to_lower", |_, a| Ok(Value::str(arg_str(&a, 0, "to_lower")?.to_lowercase())));
    r.func("strings::trim", |_, a| Ok(Value::str(arg_str(&a, 0, "trim")?.trim())));
    r.func("strings::len", |_, a| Ok(Value::usize(arg_str(&a, 0, "len")?.len())));
    r.func("strings::char_count", |_, a| Ok(Value::usize(arg_str(&a, 0, "char_count")?.chars().count())));
    r.func("strings::contains", |_, a| Ok(Value::Bool(arg_str(&a, 0, "contains")?.contains(&**arg_str(&a, 1, "contains")?))));
    r.func("strings::starts_with", |_, a| Ok(Value::Bool(arg_str(&a, 0, "starts_with")?.starts_with(&**arg_str(&a, 1, "starts_with")?))));
    r.func("strings::ends_with", |_, a| Ok(Value::Bool(arg_str(&a, 0, "ends_with")?.ends_with(&**arg_str(&a, 1, "ends_with")?))));
    r.func("strings::replace", |_, a| {
        Ok(Value::str(arg_str(&a, 0, "replace")?.replace(&**arg_str(&a, 1, "replace")?, &arg_str(&a, 2, "replace")?)))
    });
    r.func("strings::repeat", |_, a| Ok(Value::str(arg_str(&a, 0, "repeat")?.repeat(arg_usize(&a, 1, "repeat")?))));
    r.func("strings::split", |_, a| {
        let s = arg_str(&a, 0, "split")?;
        let sep = arg_str(&a, 1, "split")?;
        Ok(Value::vec(s.split(&**sep).map(Value::str).collect()))
    });
    r.func("strings::join", |it, a| {
        let items = it.to_items(arg(&a, 0, "join")?)?;
        let sep = arg_str(&a, 1, "join")?;
        let mut parts = Vec::new();
        for x in &items {
            parts.push(it.display_string(x)?);
        }
        Ok(Value::str(parts.join(&sep)))
    });

    // std::time / std::fs extras
    fn now() -> std::time::Duration {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
    }
    let _ = now;
    r.func("time::now_millis", |it, _| Ok(Value::Int(it.wall_ns() / 1_000_000, IntTy::I64)));
    r.func("time::now_unix", |it, _| Ok(Value::Int(it.wall_ns() / 1_000_000_000, IntTy::I64)));
    r.func("time::now_unix_nano", |it, _| Ok(Value::Int(it.wall_ns(), IntTy::I64)));
    r.func("time::sleep_millis", |it, a| {
        it.sleep_ns(arg_int(&a, 0, "sleep_millis")?.max(0) as u64 * 1_000_000)?;
        Ok(Value::Unit)
    });
    macro_rules! unary_math {
        ($($name:literal => $f:expr),* $(,)?) => {
            $( r.func(concat!("math::", $name), |_, a| {
                let f: fn(f64) -> f64 = $f;
                Ok(Value::float(f(arg_f64(&a, 0, $name)?)))
            }); )*
        };
    }
    unary_math!(
        "abs_f64" => f64::abs, "sqrt" => f64::sqrt, "cbrt" => f64::cbrt, "round" => f64::round,
        "floor" => f64::floor, "ceil" => f64::ceil, "trunc" => f64::trunc, "sin" => f64::sin,
        "cos" => f64::cos, "tan" => f64::tan, "asin" => f64::asin, "acos" => f64::acos,
        "atan" => f64::atan, "sinh" => f64::sinh, "cosh" => f64::cosh, "tanh" => f64::tanh,
        "exp" => f64::exp, "exp2" => f64::exp2, "ln" => f64::ln, "log2" => f64::log2,
        "log10" => f64::log10, "signum" => f64::signum, "to_radians" => f64::to_radians,
        "to_degrees" => f64::to_degrees,
    );
    r.add_const("math::PI", Value::float(std::f64::consts::PI));
    r.add_const("math::E", Value::float(std::f64::consts::E));
    r.func("fs::is_dir", |_, a| Ok(Value::Bool(std::path::Path::new(arg_str(&a, 0, "is_dir")?.as_str()).is_dir())));
    r.func("fs::is_file", |_, a| Ok(Value::Bool(std::path::Path::new(arg_str(&a, 0, "is_file")?.as_str()).is_file())));
    r.func("fs::append", |it, a| {
        let p = arg_str(&a, 0, "fs::append")?;
        let c = arg_str(&a, 1, "fs::append")?;
        let r = super::std_sys::write_gated(it, &p, c.as_bytes(), true)?;
        Ok(match r {
            Ok(()) => Value::ok(Value::Unit),
            Err(e) => io_err(e),
        })
    });
}

/// `u8::from(x)`, `i64::try_from(x)`, `u32::from_str_radix(s, 16)`, `f64::from(x)`, `char::from_u32`, `T::default()`.
/// The `Vec<u8>` argument of `T::from_le_bytes(bytes)` / `T::from_be_bytes(bytes)`.
fn byte_args(it: &mut Interpreter, args: &[Value], what: &str) -> Result<Vec<u8>, Ctl> {
    it.to_items(arg(args, 0, what)?)?
        .into_iter()
        .map(|v| match v {
            Value::Int(n, _) if (0..=255).contains(&n) => Ok(n as u8),
            other => Err(semantic(format!("{what} takes bytes (u8), got {}", other.type_name()))),
        })
        .collect()
}

pub fn assoc_numeric(it: &mut Interpreter, path: &str, args: &[Value]) -> Option<R> {
    let (ty, method) = path.rsplit_once("::")?;
    let ty = ty.rsplit("::").next().unwrap_or(ty);
    if ty == "char" {
        return match method {
            "from_u32" => Some((|| {
                let n = arg_int(args, 0, "char::from_u32")?;
                Ok(Value::option(u32::try_from(n).ok().and_then(char::from_u32).map(Value::Char)))
            })()),
            "from_digit" => Some((|| {
                let (n, radix) = (arg_int(args, 0, "from_digit")?, arg_int(args, 1, "from_digit")?);
                Ok(Value::option(char::from_digit(n as u32, radix as u32).map(Value::Char)))
            })()),
            "from" => Some((|| match arg(args, 0, "char::from")? {
                Value::Int(n, _) => Ok(Value::Char(char::from_u32(n as u32).unwrap_or('\u{fffd}'))),
                c => Ok(c),
            })()),
            "default" => Some(Ok(Value::Char('\0'))),
            _ => None,
        };
    }
    if let Some(ity) = IntTy::from_name(ty) {
        return match method {
            "from" => Some((|| match arg(args, 0, "from")? {
                Value::Int(n, _) => Ok(Value::Int(n, ity)),
                Value::Bool(b) => Ok(Value::Int(b as i128, ity)),
                Value::Char(c) => Ok(Value::Int(c as i128, ity)),
                other => Err(semantic(format!("cannot convert {} to {}", other.type_name(), ty))),
            })()),
            "try_from" => Some((|| match arg(args, 0, "try_from")? {
                Value::Int(n, _) if ity.fits(n) => Ok(Value::ok(Value::Int(n, ity))),
                Value::Int(..) => Ok(Value::err(Value::str("out of range integral type conversion attempted"))),
                other => Err(semantic(format!("cannot convert {} to {}", other.type_name(), ty))),
            })()),
            "from_str_radix" => Some((|| {
                let s = arg_str(args, 0, "from_str_radix")?;
                let radix = arg_int(args, 1, "from_str_radix")? as u32;
                Ok(match i128::from_str_radix(&s, radix) {
                    Ok(n) if ity.fits(n) => Value::ok(Value::Int(n, ity)),
                    Ok(_) => Value::err(Value::str("number too large to fit in target type")),
                    Err(e) => Value::err(Value::str(e.to_string())),
                })
            })()),
            "default" => Some(Ok(Value::Int(0, ity))),
            "from_le_bytes" | "from_be_bytes" => Some((|| {
                let mut bytes = byte_args(it, args, method)?;
                if bytes.len() != (ity.bits() / 8) as usize {
                    return Err(semantic(format!("{ty}::{method} takes {} bytes, got {}", ity.bits() / 8, bytes.len())));
                }
                if method == "from_be_bytes" {
                    bytes.reverse();
                }
                let n = bytes.iter().rev().fold(0i128, |acc, b| (acc << 8) | *b as i128);
                Ok(Value::Int(ity.wrap(n), ity))
            })()),
            "pow" | "abs" | "min" | "max" | "wrapping_add" | "wrapping_mul" | "wrapping_sub" | "checked_add" | "checked_mul" | "checked_sub" | "saturating_sub" | "saturating_add" | "rem_euclid" | "signum" | "count_ones" | "leading_zeros" | "trailing_zeros" | "abs_diff" => {
                // UFCS: i32::pow(x, 2)
                let recv = match args.first() {
                    Some(Value::Int(n, _)) => Value::Int(*n, ity),
                    _ => return None,
                };
                Some(it.call_method_value(recv, method, args[1..].to_vec(), None))
            }
            _ => None,
        };
    }
    if matches!(ty, "f64" | "f32" | "float") {
        let ft = if ty == "f32" { FloatTy::F32 } else { FloatTy::F64 };
        return match method {
            "from" => Some((|| match arg(args, 0, "from")? {
                Value::Int(n, _) => Ok(Value::Float(n as f64, ft)),
                Value::Float(f, _) => Ok(Value::Float(f, ft)),
                other => Err(semantic(format!("cannot convert {} to {}", other.type_name(), ty))),
            })()),
            "default" => Some(Ok(Value::Float(0.0, ft))),
            // `f64::from_bits(u64)` / `f32::from_bits(u32)`: the IEEE bits as the float
            "from_bits" => Some((|| {
                let n = arg_int(args, 0, "from_bits")?;
                Ok(if ft == FloatTy::F32 { Value::Float(crate::interpreter::value::f32_bits_to_carrier(n as u32), ft) } else { Value::Float(f64::from_bits(n as u64), ft) })
            })()),
            "from_le_bytes" | "from_be_bytes" => Some((|| {
                let mut bytes = byte_args(it, args, method)?;
                if method == "from_be_bytes" {
                    bytes.reverse();
                }
                match (ft, bytes.len()) {
                    (FloatTy::F32, 4) => Ok(Value::Float(crate::interpreter::value::f32_bits_to_carrier(u32::from_le_bytes(bytes.try_into().expect("4 bytes"))), ft)),
                    (_, 8) if ft != FloatTy::F32 => Ok(Value::Float(f64::from_le_bytes(bytes.try_into().expect("8 bytes")), ft)),
                    (_, n) => Err(semantic(format!("{ty}::{method} takes {} bytes, got {n}", if ft == FloatTy::F32 { 4 } else { 8 }))),
                }
            })()),
            "sqrt" | "abs" | "floor" | "ceil" | "powi" | "powf" | "min" | "max" | "sin" | "cos" | "exp" | "ln" => {
                let recv = match args.first() {
                    Some(Value::Float(f, _)) => Value::Float(*f, ft),
                    Some(Value::Int(n, _)) => Value::Float(*n as f64, ft),
                    _ => return None,
                };
                Some(it.call_method_value(recv, method, args[1..].to_vec(), None))
            }
            _ => None,
        };
    }
    match (ty, method) {
        ("String" | "string" | "str", "default") => Some(Ok(Value::str(""))),
        ("Vec" | "VecDeque", "default") => Some(Ok(Value::vec(vec![]))),
        ("HashMap", "default") => Some(Ok(Value::hash_map(BTreeMap::new()))),
        ("BTreeMap", "default") => Some(Ok(Value::btree_map(BTreeMap::new()))),
        ("HashSet", "default") => Some(Ok(Value::hash_set(BTreeMap::new()))),
        ("BTreeSet", "default") => Some(Ok(Value::btree_set(BTreeMap::new()))),
        ("bool", "default") => Some(Ok(Value::Bool(false))),
        ("Option", "default") => Some(Ok(Value::none())),
        _ => None,
    }
}

/// Which standard stream a handle value names (`io::stdout()`, `io::stderr()`, `io::stdin()`, `io::stdin().lock()`).
fn std_stream(v: &Value) -> Option<&'static str> {
    match v {
        Value::Struct(s) => match &*s.name {
            "Stdout" => Some("Stdout"),
            "Stderr" => Some("Stderr"),
            "Stdin" => Some("Stdin"),
            "StdinLock" => Some("StdinLock"),
            _ => None,
        },
        _ => None,
    }
}

/// The free functions of `windjammer_runtime::io` that print, write to a stream handle or read a whole stream.
/// Handles are the standard streams only: files are not interpreter values, so `buf_reader` and `buf_writer`
/// (which take a `File`) stay compiled-only.
fn register_io_free_fns(r: &mut Registry) {
    r.func("io::print", |it, a| {
        it.write_out(&arg_str(&a, 0, "io::print")?);
        Ok(Value::Unit)
    });
    r.func("io::println", |it, a| {
        let s = arg_str(&a, 0, "io::println")?;
        it.write_out(&s);
        it.write_out("\n");
        Ok(Value::Unit)
    });
    r.func("io::eprint", |it, a| {
        it.write_err(&arg_str(&a, 0, "io::eprint")?);
        Ok(Value::Unit)
    });
    r.func("io::eprintln", |it, a| {
        let s = arg_str(&a, 0, "io::eprintln")?;
        it.write_err(&s);
        it.write_err("\n");
        Ok(Value::Unit)
    });
    r.func("io::stdout", |_, _| Ok(strukt("Stdout", vec![])));
    r.func("io::stderr", |_, _| Ok(strukt("Stderr", vec![])));
    // OBSERVED: the port records it and replay answers from the log. Captured output is never a terminal.
    r.func("io::is_terminal", |it, _| {
        use std::io::IsTerminal;
        Ok(Value::Bool(
            !it.capture_output && std::io::stdout().is_terminal(),
        ))
    });
    fn put(it: &mut Interpreter, w: &Value, b: &[u8], what: &str) -> R<Value> {
        match std_stream(w) {
            Some("Stdout") => it.write_out_bytes(b),
            Some("Stderr") => it.write_err_bytes(b),
            _ => {
                return Err(semantic(format!(
                    "`{what}` writes to io::stdout() or io::stderr() in the interpreter"
                )))
            }
        }
        Ok(Value::ok(Value::Unit))
    }
    r.func("io::write_str", |it, a| {
        let s = arg_str(&a, 1, "io::write_str")?;
        put(
            it,
            &arg(&a, 0, "io::write_str")?,
            s.as_bytes(),
            "io::write_str",
        )
    });
    r.func("io::write_all", |it, a| {
        let items = it.to_items(arg(&a, 1, "io::write_all")?)?;
        let bytes: Vec<u8> = items
            .iter()
            .map(|v| {
                let n = arg_int(std::slice::from_ref(v), 0, "io::write_all")?;
                u8::try_from(n).map_err(|_| {
                    semantic(format!("`io::write_all` takes bytes (0..=255), found {n}"))
                })
            })
            .collect::<R<_>>()?;
        put(it, &arg(&a, 0, "io::write_all")?, &bytes, "io::write_all")
    });
    r.func("io::flush", |it, a| {
        match std_stream(&arg(&a, 0, "io::flush")?) {
            Some("Stdout") => it.flush(),
            Some(_) => {}
            None => {
                return Err(semantic(
                    "`io::flush` flushes io::stdout() or io::stderr() in the interpreter",
                ))
            }
        }
        Ok(Value::ok(Value::Unit))
    });
    r.pure(Kind::Struct, "lock", |_, v, _| {
        if std_stream(v) != Some("Stdin") {
            return Err(semantic("`lock` is only available on stdin"));
        }
        Ok(strukt("StdinLock", vec![]))
    });
    r.func("io::read_all", |_, a| {
        use std::io::Read;
        if !matches!(
            std_stream(&arg(&a, 0, "io::read_all")?),
            Some("Stdin" | "StdinLock")
        ) {
            return Err(semantic(
                "`io::read_all` reads io::stdin() in the interpreter",
            ));
        }
        let mut buf = Vec::new();
        Ok(match std::io::stdin().read_to_end(&mut buf) {
            Ok(_) => Value::ok(Value::vec(
                buf.into_iter().map(|b| Value::int(b as i128)).collect(),
            )),
            Err(e) => io_err(e),
        })
    });
    r.func("io::read_lines", |_, a| {
        use std::io::BufRead;
        // the runtime takes a `BufRead`: `Stdin` itself is not one, its lock is
        if std_stream(&arg(&a, 0, "io::read_lines")?) != Some("StdinLock") {
            return Err(semantic(
                "`io::read_lines` needs a buffered reader: pass `io::stdin().lock()`",
            ));
        }
        let lines = std::io::stdin()
            .lock()
            .lines()
            .map_while(Result::ok)
            .map(Value::str)
            .collect();
        Ok(Value::vec(lines))
    });
}
