//! Data-format std modules: `std::json`, `std::regex`, `std::csv`, `std::url`, `std::mime`,
//! `std::crypto` (hashes and base64) and `std::time` (`DateTime`). Backed by the same crates as
//! `windjammer-runtime`, so results are identical to compiled programs.

use super::*;
use crate::interpreter::native::{downcast, Native};
use crate::interpreter::{mime_core, url_core};
use crate::parser::Type;
use std::any::Any;

/// A string value.
pub(super) fn s(v: &str) -> Value {
    crate::interpreter::value::Value::str(v)
}

macro_rules! native {
    ($t:ty, $n:literal) => {
        impl Native for $t {
            fn type_name(&self) -> &'static str {
                $n
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
        }
    };
}

fn field(v: &Value, name: &str) -> Option<Value> {
    v.struct_field(name).cloned()
}

fn strings_of(it: &mut Interpreter, v: Value) -> R<Vec<String>> {
    Ok(it.to_items(v)?.iter().map(|x| if let Value::Str(t) = x { (**t).clone() } else { String::new() }).collect())
}

fn bytes_of(it: &mut Interpreter, v: Value) -> R<Vec<u8>> {
    Ok(it.to_items(v)?.into_iter().map(|x| if let Value::Int(n, _) = x { n as u8 } else { 0 }).collect())
}

fn bytes_value(b: &[u8]) -> Value {
    Value::vec(b.iter().map(|x| Value::Int(*x as i128, IntTy::U8)).collect())
}

pub fn register(r: &mut Registry) {
    for t in ["Value", "Regex", "Match", "Captures", "Url", "DateTime"] {
        r.type_name(t);
    }
    register_json(r);
    register_regex(r);
    register_csv_url_mime(r);
    register_crypto(r);
    register_time(r);
}

// ======================================================================= json

/// The std type a `json::Value` is, as [`Registry::std_type`] names it.
pub(super) const JSON_VALUE: &str = "json::Value";

/// A document. Test builds also keep the count of nodes copied out of it (`json_copy`): the op count the ratchet reads, kept on
/// the object so it needs no `static` or `thread_local`.
struct JsonObj(
    RefCell<serde_json::Value>,
    #[cfg(test)] std::cell::Cell<u64>,
);
native!(JsonObj, "JsonValue");

/// A host `json::Value` holding `v`.
pub(super) fn jv(v: serde_json::Value) -> Value {
    Value::Native(Rc::new(JsonObj(
        RefCell::new(v),
        #[cfg(test)]
        std::cell::Cell::new(0),
    )))
}

/// Borrow the document behind a `json::Value` for the length of `f`. Every read accessor goes through this: copying the whole
/// document per call made a walk over an n-element array cost O(n^2) (the `json_roundtrip` workload).
fn json_ref<T>(v: &Value, f: impl FnOnce(&serde_json::Value) -> T) -> R<T> {
    downcast::<JsonObj>(v)
        .map(|j| f(&j.0.borrow()))
        .ok_or_else(|| semantic(format!("expected a json::Value, found {}", v.type_name())))
}

#[cfg(test)]
fn json_nodes(j: &serde_json::Value) -> u64 {
    1 + match j {
        serde_json::Value::Array(a) => a.iter().map(json_nodes).sum::<u64>(),
        serde_json::Value::Object(o) => o.values().map(json_nodes).sum::<u64>(),
        _ => 0,
    }
}

/// An owned copy of a part of the document behind `v` (`pick` chooses the part; `Some` picks all of it): the only place a
/// document is copied.
fn json_copy(
    v: &Value,
    pick: impl FnOnce(&serde_json::Value) -> Option<&serde_json::Value>,
) -> R<Option<serde_json::Value>> {
    let j = downcast::<JsonObj>(v)
        .ok_or_else(|| semantic(format!("expected a json::Value, found {}", v.type_name())))?;
    let doc = j.0.borrow();
    let part = pick(&doc);
    #[cfg(test)]
    j.1.set(j.1.get() + part.map_or(0, json_nodes));
    Ok(part.cloned())
}

fn json_of(v: &Value) -> R<serde_json::Value> {
    Ok(json_copy(v, |j| Some(j))?.expect("the whole document is always picked"))
}

/// Host `json::Value` objects encode as themselves inside typed values.
fn native_json(v: &Value) -> Option<serde_json::Value> {
    json_of(v).ok()
}

fn encoded(it: &Interpreter, v: &Value, pretty: bool) -> Value {
    let wire = |n: &str| it.structs.get(n).map(|d| d.wire.clone());
    // test-only mutant `json` (debug builds): compact and pretty output swap
    let pretty = pretty != it.mutant("json");
    match super::json_codec::encode(v, pretty, native_json, &wire) {
        Ok(t) => Value::ok(s(&t)),
        Err(e) => Value::err(s(&e)),
    }
}

fn register_json(r: &mut Registry) {
    r.type_name(JSON_VALUE);
    r.func("json::parse", |_, a| {
        Ok(match serde_json::from_str::<serde_json::Value>(arg_str(&a, 0, "parse")?.as_str()) {
            Ok(v) => Value::ok(jv(v)),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    // a json::Value, or any encodable value (the runtime's `stringify` is generic over Serialize)
    r.func("json::stringify", |it, a| Ok(encoded(it, &arg(&a, 0, "stringify")?, false)));
    r.func("json::stringify_pretty", |it, a| Ok(encoded(it, &arg(&a, 0, "stringify_pretty")?, true)));
    r.func("json::to_string", |it, a| Ok(encoded(it, &arg(&a, 0, "to_string")?, false)));
    r.func("json::to_string_pretty", |it, a| Ok(encoded(it, &arg(&a, 0, "to_string_pretty")?, true)));
    r.func("json::parse_string", |it, a| {
        let ty = it.type_hint.take().ok_or_else(|| {
            unsupported("`json::parse_string` needs its target type: `json::parse_string::<T>(text)` or `let x: Result<T, string> = ...`")
        })?;
        let ty = match ty {
            Type::Result(ok, _) => *ok,
            other => other,
        };
        let text = arg_str(&a, 0, "parse_string")?;
        Ok(match super::json_codec::decode(it, text.as_str(), &ty) {
            Ok(v) => Value::ok(v),
            Err(m) => Value::err(s(&m)),
        })
    });
    macro_rules! pred {
        ($path:literal, $m:ident) => {
            r.func($path, |_, a| {
                Ok(Value::Bool(json_ref(&arg(&a, 0, $path)?, |j| j.$m())?))
            });
        };
    }
    pred!("json::is_object", is_object);
    pred!("json::is_array", is_array);
    pred!("json::is_string", is_string);
    pred!("json::is_number", is_number);
    pred!("json::is_bool", is_boolean);
    pred!("json::is_null", is_null);
    r.func("json::get", |_, a| {
        let doc = arg(&a, 0, "get")?;
        json_ref(&doc, |_| ())?;
        let key = arg_str(&a, 1, "get")?;
        let hit = json_copy(&doc, |j| j.get(key.as_str()))?;
        Ok(Value::option(hit.map(jv)))
    });
    r.func("json::get_index", |_, a| {
        let doc = arg(&a, 0, "get_index")?;
        json_ref(&doc, |_| ())?;
        let i = arg_usize(&a, 1, "get_index")?;
        let hit = json_copy(&doc, |j| j.get(i))?;
        Ok(Value::option(hit.map(jv)))
    });
    r.func("json::as_str", |_, a| {
        Ok(Value::option(json_ref(&arg(&a, 0, "as_str")?, |j| {
            j.as_str().map(s)
        })?))
    });
    r.func("json::as_i64", |_, a| {
        Ok(Value::option(json_ref(&arg(&a, 0, "as_i64")?, |j| {
            j.as_i64().map(|n| Value::Int(n as i128, IntTy::I64))
        })?))
    });
    r.func("json::as_f64", |_, a| {
        Ok(Value::option(json_ref(&arg(&a, 0, "as_f64")?, |j| {
            j.as_f64().map(Value::float)
        })?))
    });
    r.func("json::as_bool", |_, a| {
        Ok(Value::option(json_ref(&arg(&a, 0, "as_bool")?, |j| {
            j.as_bool().map(Value::Bool)
        })?))
    });
    r.func("json::len", |_, a| {
        Ok(Value::usize(json_ref(&arg(&a, 0, "len")?, |j| match j {
            serde_json::Value::Array(x) => x.len(),
            serde_json::Value::Object(o) => o.len(),
            serde_json::Value::String(t) => t.len(),
            _ => 0,
        })?))
    });
    r.func("json::is_empty", |_, a| {
        Ok(Value::Bool(json_ref(
            &arg(&a, 0, "is_empty")?,
            |j| match j {
                serde_json::Value::Array(x) => x.is_empty(),
                serde_json::Value::Object(o) => o.is_empty(),
                serde_json::Value::String(t) => t.is_empty(),
                _ => true,
            },
        )?))
    });
    r.func("json::keys", |_, a| {
        let keys = json_ref(&arg(&a, 0, "keys")?, |j| {
            j.as_object()
                .map(|o| o.keys().map(|k| s(k)).collect())
                .unwrap_or_default()
        })?;
        Ok(Value::vec(keys))
    });
    r.func("json::set", |_, a| {
        let target = arg(&a, 0, "set")?;
        let obj = downcast::<JsonObj>(&target).ok_or_else(|| semantic("json::set needs a json::Value"))?;
        let key = arg_str(&a, 1, "set")?;
        let new = json_of(&arg(&a, 2, "set")?)?;
        let mut cur = obj.0.borrow_mut();
        Ok(match cur.as_object_mut() {
            Some(o) => {
                o.insert((*key).clone(), new);
                Value::ok(Value::Unit)
            }
            None => Value::err(s("not a JSON object")),
        })
    });
    r.func("json::object", |_, _| Ok(jv(serde_json::Value::Object(Default::default()))));
    r.func("json::array", |_, _| Ok(jv(serde_json::Value::Array(vec![]))));
    r.func("json::null", |_, _| Ok(jv(serde_json::Value::Null)));
    r.func("json::boolean", |_, a| Ok(jv(serde_json::Value::Bool(matches!(arg(&a, 0, "boolean")?, Value::Bool(true))))));
    // `Number::from_f64`: NaN and infinities are not JSON numbers, as in the runtime's `number_f64 -> Result`
    r.func("json::number_f64", |_, a| {
        Ok(match serde_json::Number::from_f64(arg_f64(&a, 0, "number_f64")?) {
            Some(n) => Value::ok(jv(serde_json::Value::Number(n))),
            None => Value::err(s("Invalid number")),
        })
    });
    r.func("json::number_i64", |_, a| Ok(jv(serde_json::Value::from(arg_int(&a, 0, "number_i64")? as i64))));
    r.func("json::json_string", |_, a| Ok(jv(serde_json::Value::String(arg_str(&a, 0, "json_string")?.to_string()))));
    r.native("JsonValue", "clone", |_, v, _| Ok(jv(json_of(v)?)));
}

// ===================================================================== regex

struct RegexObj(regex::Regex);
native!(RegexObj, "Regex");

fn re_of(v: &Value) -> R<&regex::Regex> {
    downcast::<RegexObj>(v).map(|r| &r.0).ok_or_else(|| semantic("expected a Regex"))
}

fn match_val(m: regex::Match) -> Value {
    Value::std_struct(
        "Match",
        vec![
            ("text", s(m.as_str())),
            ("start", Value::Int(m.start() as i128, IntTy::I64)),
            ("end", Value::Int(m.end() as i128, IntTy::I64)),
        ],
    )
}

fn captures_val(re: &regex::Regex, c: &regex::Captures) -> Value {
    let groups: Vec<Value> = (0..c.len()).map(|i| Value::option(c.get(i).map(|m| s(m.as_str())))).collect();
    let mut named = std::collections::BTreeMap::new();
    for n in re.capture_names().flatten() {
        if let Some(m) = c.name(n) {
            named.insert(Key(s(n)), s(m.as_str()));
        }
    }
    Value::std_struct(
        "Captures",
        vec![
            ("groups", Value::vec(groups)),
            ("named", Value::btree_map(named)),
        ],
    )
}

fn build(pattern: &str, ci: bool) -> Value {
    match regex::RegexBuilder::new(pattern).case_insensitive(ci).build() {
        Ok(re) => Value::ok(Value::Native(Rc::new(RegexObj(re)))),
        Err(e) => Value::err(s(&e.to_string())),
    }
}

fn register_regex(r: &mut Registry) {
    r.func("regex::compile", |_, a| Ok(build(arg_str(&a, 0, "compile")?.as_str(), false)));
    r.func("regex::new", |_, a| Ok(build(arg_str(&a, 0, "new")?.as_str(), false)));
    r.func("regex::compile_case_insensitive", |_, a| Ok(build(arg_str(&a, 0, "compile_case_insensitive")?.as_str(), true)));
    macro_rules! one_shot {
        ($path:literal, |$re:ident, $a:ident| $body:expr) => {
            r.func($path, |_, $a| {
                Ok(match regex::Regex::new(arg_str(&$a, 0, $path)?.as_str()) {
                    Ok($re) => Value::ok($body),
                    Err(e) => Value::err(s(&e.to_string())),
                })
            });
        };
    }
    one_shot!("regex::is_match", |re, a| Value::Bool(re.is_match(arg_str(&a, 1, "is_match")?.as_str())));
    one_shot!("regex::find", |re, a| Value::option(re.find(arg_str(&a, 1, "find")?.as_str()).map(|m| s(m.as_str()))));
    one_shot!("regex::replace", |re, a| s(&re.replace(arg_str(&a, 1, "replace")?.as_str(), arg_str(&a, 2, "replace")?.as_str())));
    one_shot!("regex::replace_all", |re, a| s(&re.replace_all(arg_str(&a, 1, "replace_all")?.as_str(), arg_str(&a, 2, "replace_all")?.as_str())));
    one_shot!("regex::split", |re, a| Value::vec(re.split(arg_str(&a, 1, "split")?.as_str()).map(s).collect()));
    one_shot!("regex::find_all", |re, a| Value::vec(re.find_iter(arg_str(&a, 1, "find_all")?.as_str()).map(|m| s(m.as_str())).collect()));
    r.func("regex::escape", |_, a| Ok(s(&regex::escape(arg_str(&a, 0, "escape")?.as_str()))));
    r.func("regex::compile_with_flags", |_, a| {
        let mut b = regex::RegexBuilder::new(arg_str(&a, 0, "compile_with_flags")?.as_str());
        for f in arg_str(&a, 1, "compile_with_flags")?.chars() {
            match f {
                'i' => b.case_insensitive(true),
                'm' => b.multi_line(true),
                's' => b.dot_matches_new_line(true),
                _ => return Ok(Value::err(s(&format!("Unknown regex flag: {}", f)))),
            };
        }
        Ok(match b.build() {
            Ok(re) => Value::ok(Value::Native(Rc::new(RegexObj(re)))),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    // the pre-compiled forms take the `Regex` first
    r.func("regex::is_match_compiled", |_, a| Ok(Value::Bool(re_of(&super::channel::raw_arg(&a, 0, "is_match_compiled")?)?.is_match(arg_str(&a, 1, "is_match_compiled")?.as_str()))));
    r.func("regex::find_compiled", |_, a| {
        Ok(Value::option(re_of(&super::channel::raw_arg(&a, 0, "find_compiled")?)?.find(arg_str(&a, 1, "find_compiled")?.as_str()).map(|m| s(m.as_str()))))
    });
    r.func("regex::find_all_compiled", |_, a| {
        Ok(Value::vec(re_of(&super::channel::raw_arg(&a, 0, "find_all_compiled")?)?.find_iter(arg_str(&a, 1, "find_all_compiled")?.as_str()).map(|m| s(m.as_str())).collect()))
    });
    r.func("regex::replace_compiled", |_, a| {
        Ok(s(&re_of(&super::channel::raw_arg(&a, 0, "replace_compiled")?)?.replace(arg_str(&a, 1, "replace_compiled")?.as_str(), arg_str(&a, 2, "replace_compiled")?.as_str())))
    });
    r.func("regex::replace_all_compiled", |_, a| {
        Ok(s(&re_of(&super::channel::raw_arg(&a, 0, "replace_all_compiled")?)?.replace_all(arg_str(&a, 1, "replace_all_compiled")?.as_str(), arg_str(&a, 2, "replace_all_compiled")?.as_str())))
    });
    r.native("Regex", "is_match", |_, v, a| Ok(Value::Bool(re_of(v)?.is_match(arg_str(&a, 0, "is_match")?.as_str()))));
    r.native("Regex", "find", |_, v, a| Ok(Value::option(re_of(v)?.find(arg_str(&a, 0, "find")?.as_str()).map(match_val))));
    r.native("Regex", "find_all", |_, v, a| {
        Ok(Value::vec(re_of(v)?.find_iter(arg_str(&a, 0, "find_all")?.as_str()).map(match_val).collect()))
    });
    r.native("Regex", "captures", |_, v, a| {
        let re = re_of(v)?;
        Ok(Value::option(re.captures(arg_str(&a, 0, "captures")?.as_str()).map(|c| captures_val(re, &c))))
    });
    r.native("Regex", "captures_all", |_, v, a| {
        let re = re_of(v)?;
        Ok(Value::vec(re.captures_iter(arg_str(&a, 0, "captures_all")?.as_str()).map(|c| captures_val(re, &c)).collect()))
    });
    r.native("Regex", "replace", |_, v, a| {
        Ok(s(&re_of(v)?.replace(arg_str(&a, 0, "replace")?.as_str(), arg_str(&a, 1, "replace")?.as_str())))
    });
    r.native("Regex", "replace_all", |_, v, a| {
        Ok(s(&re_of(v)?.replace_all(arg_str(&a, 0, "replace_all")?.as_str(), arg_str(&a, 1, "replace_all")?.as_str())))
    });
    r.native("Regex", "split", |_, v, a| Ok(Value::vec(re_of(v)?.split(arg_str(&a, 0, "split")?.as_str()).map(s).collect())));
    r.native("Regex", "clone", |_, v, _| Ok(v.clone()));
    // Match / Captures are plain structs whose methods are builtin
    r.native("Match", "text", |_, v, _| Ok(field(v, "text").unwrap_or(Value::Unit)));
    r.native("Match", "start", |_, v, _| Ok(field(v, "start").unwrap_or(Value::Unit)));
    r.native("Match", "end", |_, v, _| Ok(field(v, "end").unwrap_or(Value::Unit)));
    r.native("Match", "range", |_, v, _| Ok(Value::tuple(vec![field(v, "start").unwrap_or(Value::Unit), field(v, "end").unwrap_or(Value::Unit)])));
    fn group(v: &Value, i: usize) -> Value {
        match field(v, "groups") {
            Some(Value::Vec(g)) => g.get(i).cloned().unwrap_or_else(Value::none),
            _ => Value::none(),
        }
    }
    r.native("Captures", "full_match", |_, v, _| Ok(group(v, 0)));
    r.native("Captures", "get", |_, v, a| Ok(group(v, arg_usize(&a, 0, "get")?)));
    r.native("Captures", "groups", |_, v, _| Ok(field(v, "groups").unwrap_or_else(|| Value::vec(vec![]))));
    r.native("Captures", "len", |_, v, _| {
        Ok(Value::Int(match field(v, "groups") {
            Some(Value::Vec(g)) => g.len() as i128,
            _ => 0,
        }, IntTy::I64))
    });
    r.native("Captures", "name", |_, v, a| {
        let n = arg_str(&a, 0, "name")?;
        Ok(match field(v, "named") {
            Some(Value::Map(m)) => Value::option(m.get_cloned(&Key(Value::str((*n).clone())))),
            _ => Value::none(),
        })
    });
}

// ================================================================ csv/url/mime

fn register_csv_url_mime(r: &mut Registry) {
    // std declares these as returning the Rust `csv` crate's builder types, which have no
    // Windjammer surface (and no runtime counterpart): loud, pointing at the supported API
    r.func("csv::reader_with_delimiter", |_, _| {
        Err(unsupported("`csv::reader_with_delimiter` returns the Rust csv crate's builder, which has no Windjammer API; use `csv::parse`"))
    });
    r.func("csv::writer_with_delimiter", |_, _| {
        Err(unsupported("`csv::writer_with_delimiter` returns the Rust csv crate's builder, which has no Windjammer API; use `csv::write`"))
    });
    r.func("csv::parse", |it, a| csv_parse(it, &arg_str(&a, 0, "parse")?, b',', false));
    r.func("csv::parse_bytes", |it, a| {
        let b = bytes_of(it, arg(&a, 0, "parse_bytes")?)?;
        csv_parse(it, &String::from_utf8_lossy(&b), b',', false)
    });
    r.func("csv::parse_with_headers", |it, a| csv_parse(it, &arg_str(&a, 0, "parse_with_headers")?, b',', true));
    r.func("csv::write", |it, a| {
        let rows = rows_of(it, arg(&a, 0, "write")?)?;
        csv_write(None, &rows)
    });
    r.func("csv::write_with_headers", |it, a| {
        let head = strings_of(it, arg(&a, 0, "write_with_headers")?)?;
        let rows = rows_of(it, arg(&a, 1, "write_with_headers")?)?;
        csv_write(Some(head), &rows)
    });

    r.func("url::parse", |_, a| {
        Ok(
            match crate::interpreter::url_core::parse(&crate::interpreter::builtins::arg_str(
                &a, 0, "parse",
            )?) {
                Ok(u) => crate::interpreter::value::Value::ok(
                    crate::interpreter::builtins::std_data::url_value(&u),
                ),
                Err(e) => crate::interpreter::value::Value::err(
                    crate::interpreter::builtins::std_data::s(&e),
                ),
            },
        )
    });
    r.func("url::format", |_, a| {
        Ok(crate::interpreter::builtins::std_data::s(
            &crate::interpreter::url_core::format(&crate::interpreter::builtins::std_data::url_of(
                &crate::interpreter::builtins::arg(&a, 0, "format")?,
            )?),
        ))
    });
    r.func("url::join", |_, a| {
        let rel = arg_str(&a, 1, "join")?;
        Ok(match url::Url::parse(arg_str(&a, 0, "join")?.as_str()).and_then(|b| b.join(rel.as_str())) {
            Ok(u) => Value::ok(s(u.as_str())),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });

    for (n, v) in MIME_CONSTS {
        r.add_const(format!("mime::{}", n), s(v));
    }
    r.func("mime::from_extension", |_, a| {
        Ok(crate::interpreter::builtins::std_data::s(
            crate::interpreter::mime_core::from_extension(&crate::interpreter::builtins::arg_str(
                &a,
                0,
                "from_extension",
            )?),
        ))
    });
    r.func("mime::from_path", |_, a| {
        Ok(crate::interpreter::builtins::std_data::s(
            crate::interpreter::mime_core::from_path(std::path::Path::new(
                &*crate::interpreter::builtins::arg_str(&a, 0, "from_path")?,
            )),
        ))
    });
    r.func("mime::is_text", |_, a| {
        let m = arg_str(&a, 0, "is_text")?;
        Ok(Value::Bool(["text/", "application/json", "application/javascript", "application/xml"].iter().any(|p| m.starts_with(p))))
    });
    r.func("mime::is_image", |_, a| Ok(Value::Bool(arg_str(&a, 0, "is_image")?.starts_with("image/"))));
    r.func("mime::is_audio", |_, a| Ok(Value::Bool(arg_str(&a, 0, "is_audio")?.starts_with("audio/"))));
    r.func("mime::is_video", |_, a| Ok(Value::Bool(arg_str(&a, 0, "is_video")?.starts_with("video/"))));
}

/// A `Url` value from the shared core's parts, in the field order of `std/url.wj`.
fn url_value(u: &url_core::Url) -> Value {
    crate::interpreter::value::Value::std_struct(
        "Url",
        std::vec::Vec::from([
            (
                "scheme",
                crate::interpreter::builtins::std_data::s(&u.scheme),
            ),
            ("host", crate::interpreter::builtins::std_data::s(&u.host)),
            (
                "port",
                crate::interpreter::value::Value::option(std::option::Option::map(u.port, |p| {
                    crate::interpreter::value::Value::Int(
                        std::primitive::i128::from(p),
                        crate::interpreter::int::IntTy::U16,
                    )
                })),
            ),
            ("path", crate::interpreter::builtins::std_data::s(&u.path)),
            (
                "query",
                crate::interpreter::builtins::std_data::opt_text(&u.query),
            ),
            (
                "fragment",
                crate::interpreter::builtins::std_data::opt_text(&u.fragment),
            ),
        ]),
    )
}

/// An optional text as an `Option<string>` value.
fn opt_text(t: &Option<String>) -> Value {
    crate::interpreter::value::Value::option(std::option::Option::map(
        std::option::Option::as_deref(t),
        crate::interpreter::builtins::std_data::s,
    ))
}

/// The shared core's parts of a `Url` value (the inverse of `url_value`).
fn url_of(v: &Value) -> R<url_core::Url> {
    Ok(crate::interpreter::url_core::Url {
        scheme: crate::interpreter::builtins::std_data::text_field(v, "scheme")?,
        host: crate::interpreter::builtins::std_data::text_field(v, "host")?,
        port: std::option::Option::transpose(std::option::Option::map(
            crate::interpreter::builtins::std_data::option_field(v, "port")?,
            |p| crate::interpreter::builtins::u16_of(&p, "port"),
        ))?,
        path: crate::interpreter::builtins::std_data::text_field(v, "path")?,
        query: std::option::Option::transpose(std::option::Option::map(
            crate::interpreter::builtins::std_data::option_field(v, "query")?,
            |t| crate::interpreter::builtins::text_of(&t, "query"),
        ))?,
        fragment: std::option::Option::transpose(std::option::Option::map(
            crate::interpreter::builtins::std_data::option_field(v, "fragment")?,
            |t| crate::interpreter::builtins::text_of(&t, "fragment"),
        ))?,
    })
}

/// Field `name` of a struct value, with references followed.
fn some_field(v: &Value, name: &str) -> R<Value> {
    crate::interpreter::place::deref_value(std::clone::Clone::clone(
        std::option::Option::ok_or_else(
            crate::interpreter::value::Value::struct_field(v, name),
            || {
                crate::interpreter::error::wrong_kind(
                    name,
                    "a struct with that field",
                    &crate::interpreter::value::Value::type_name(v),
                )
            },
        )?,
    ))
}

/// The text in field `name` of a struct value.
fn text_field(v: &Value, name: &str) -> R<String> {
    crate::interpreter::builtins::text_of(
        &crate::interpreter::builtins::std_data::some_field(v, name)?,
        name,
    )
}

/// The `Option` in field `name` of a struct value.
fn option_field(v: &Value, name: &str) -> R<Option<Value>> {
    std::option::Option::ok_or_else(
        std::option::Option::map(
            crate::interpreter::value::Value::as_option(
                &crate::interpreter::builtins::std_data::some_field(v, name)?,
            ),
            |o| std::option::Option::map(o, std::clone::Clone::clone),
        ),
        || crate::interpreter::error::wrong_kind(name, "an Option", "another type"),
    )
}

fn rows_of(it: &mut Interpreter, v: Value) -> R<Vec<Vec<String>>> {
    let mut out = Vec::new();
    for row in it.to_items(v)? {
        out.push(strings_of(it, row)?);
    }
    Ok(out)
}

fn csv_parse(_: &mut Interpreter, data: &str, delim: u8, with_headers: bool) -> R {
    let mut rd = csv::ReaderBuilder::new().has_headers(false).delimiter(delim).from_reader(std::io::Cursor::new(data));
    let mut rows: Vec<Vec<String>> = Vec::new();
    for rec in rd.records() {
        match rec {
            Ok(r) => rows.push(r.iter().map(|f| f.to_string()).collect()),
            Err(e) => return Ok(Value::err(s(&e.to_string()))),
        }
    }
    let to_val = |rows: Vec<Vec<String>>| Value::vec(rows.into_iter().map(|r| Value::vec(r.iter().map(|f| s(f)).collect())).collect());
    if with_headers {
        let head = if rows.is_empty() { Vec::new() } else { rows.remove(0) };
        return Ok(Value::ok(Value::tuple(vec![Value::vec(head.iter().map(|f| s(f)).collect()), to_val(rows)])));
    }
    Ok(Value::ok(to_val(rows)))
}

fn csv_write(head: Option<Vec<String>>, rows: &[Vec<String>]) -> R {
    let mut w = csv::Writer::from_writer(vec![]);
    if let Some(h) = head {
        if let Err(e) = w.write_record(&h) {
            return Ok(Value::err(s(&e.to_string())));
        }
    }
    for r in rows {
        if let Err(e) = w.write_record(r) {
            return Ok(Value::err(s(&e.to_string())));
        }
    }
    Ok(match w.into_inner() {
        Ok(d) => Value::ok(s(&String::from_utf8_lossy(&d))),
        Err(e) => Value::err(s(&e.to_string())),
    })
}

const MIME_CONSTS: &[(&str, &str)] = &[
    ("TEXT_HTML", mime_core::TEXT_HTML),
    ("TEXT_PLAIN", mime_core::TEXT_PLAIN),
    ("TEXT_CSS", mime_core::TEXT_CSS),
    ("TEXT_XML", mime_core::TEXT_XML),
    ("TEXT_CSV", mime_core::TEXT_CSV),
    ("APPLICATION_JSON", mime_core::APPLICATION_JSON),
    ("APPLICATION_JAVASCRIPT", mime_core::APPLICATION_JAVASCRIPT),
    ("APPLICATION_WASM", mime_core::APPLICATION_WASM),
    ("APPLICATION_PDF", mime_core::APPLICATION_PDF),
    ("APPLICATION_ZIP", mime_core::APPLICATION_ZIP),
    (
        "APPLICATION_OCTET_STREAM",
        mime_core::APPLICATION_OCTET_STREAM,
    ),
    ("APPLICATION_XML", mime_core::APPLICATION_XML),
    ("APPLICATION_TYPESCRIPT", mime_core::APPLICATION_TYPESCRIPT),
    ("APPLICATION_SOURCEMAP", mime_core::APPLICATION_SOURCEMAP),
    ("IMAGE_PNG", mime_core::IMAGE_PNG),
    ("IMAGE_JPEG", mime_core::IMAGE_JPEG),
    ("IMAGE_GIF", mime_core::IMAGE_GIF),
    ("IMAGE_SVG", mime_core::IMAGE_SVG),
    ("IMAGE_WEBP", mime_core::IMAGE_WEBP),
    ("IMAGE_ICO", mime_core::IMAGE_ICO),
    ("AUDIO_MPEG", mime_core::AUDIO_MPEG),
    ("AUDIO_OGG", mime_core::AUDIO_OGG),
    ("AUDIO_WAV", mime_core::AUDIO_WAV),
    ("AUDIO_WEBM", mime_core::AUDIO_WEBM),
    ("VIDEO_MP4", mime_core::VIDEO_MP4),
    ("VIDEO_WEBM", mime_core::VIDEO_WEBM),
    ("VIDEO_OGG", mime_core::VIDEO_OGG),
    ("FONT_WOFF", mime_core::FONT_WOFF),
    ("FONT_WOFF2", mime_core::FONT_WOFF2),
    ("FONT_TTF", mime_core::FONT_TTF),
    ("FONT_OTF", mime_core::FONT_OTF),
];

// =================================================================== crypto

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn register_crypto(r: &mut Registry) {
    use base64::{engine::general_purpose, Engine as _};
    use sha2::Digest;
    r.func("crypto::base64_encode", |_, a| Ok(s(&general_purpose::STANDARD.encode(arg_str(&a, 0, "base64_encode")?.as_bytes()))));
    r.func("crypto::base64_decode", |_, a| {
        Ok(match general_purpose::STANDARD.decode(arg_str(&a, 0, "base64_decode")?.as_bytes()) {
            Ok(b) => match String::from_utf8(b) {
                Ok(t) => Value::ok(s(&t)),
                Err(e) => Value::err(s(&e.to_string())),
            },
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    r.func("crypto::base64_encode_bytes", |it, a| {
        Ok(s(&general_purpose::STANDARD.encode(bytes_of(it, arg(&a, 0, "base64_encode_bytes")?)?)))
    });
    r.func("crypto::base64_decode_bytes", |_, a| {
        Ok(match general_purpose::STANDARD.decode(arg_str(&a, 0, "base64_decode_bytes")?.as_bytes()) {
            Ok(b) => Value::ok(bytes_value(&b)),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    for n in ["crypto::sha256", "crypto::sha256_hex"] {
        r.func(n, |_, a| Ok(s(&hex(&sha2::Sha256::digest(arg_str(&a, 0, "sha256")?.as_bytes())))));
    }
    r.func("crypto::sha512", |_, a| Ok(s(&hex(&sha2::Sha512::digest(arg_str(&a, 0, "sha512")?.as_bytes())))));
    r.func("crypto::sha256_bytes", |it, a| Ok(bytes_value(&sha2::Sha256::digest(bytes_of(it, arg(&a, 0, "sha256_bytes")?)?))));
    r.func("crypto::sha512_bytes", |it, a| Ok(bytes_value(&sha2::Sha512::digest(bytes_of(it, arg(&a, 0, "sha512_bytes")?)?))));
    r.func("crypto::sha1_bytes", |it, a| Ok(bytes_value(&sha1::Sha1::digest(bytes_of(it, arg(&a, 0, "sha1_bytes")?)?))));
    // HMAC-SHA-256 and constant-time comparison: pure computation, so no capability check (like the hashes above).
    r.func("crypto::hmac_sha256", |_, a| {
        Ok(s(&hex(&hmac_sha256(arg_str(&a, 0, "hmac_sha256")?.as_bytes(), arg_str(&a, 1, "hmac_sha256")?.as_bytes()))))
    });
    r.func("crypto::hmac_sha256_bytes", |it, a| {
        let key = bytes_of(it, arg(&a, 0, "hmac_sha256_bytes")?)?;
        let data = bytes_of(it, arg(&a, 1, "hmac_sha256_bytes")?)?;
        Ok(bytes_value(&hmac_sha256(&key, &data)))
    });
    r.func("crypto::verify_hmac_sha256", |_, a| {
        use hmac::Mac;
        let expected = match hex_decode(&arg_str(&a, 2, "verify_hmac_sha256")?) {
            Some(b) => b,
            None => return Ok(Value::Bool(false)),
        };
        let (key, data) = (arg_str(&a, 0, "verify_hmac_sha256")?, arg_str(&a, 1, "verify_hmac_sha256")?);
        let mut mac = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(key.as_bytes()).expect("HMAC accepts keys of any length");
        mac.update(data.as_bytes());
        Ok(Value::Bool(mac.verify_slice(&expected).is_ok()))
    });
    r.func("crypto::constant_time_eq", |_, a| {
        use subtle::ConstantTimeEq;
        let (xs, ys) = (arg_str(&a, 0, "constant_time_eq")?, arg_str(&a, 1, "constant_time_eq")?);
        let (x, y) = (xs.as_bytes(), ys.as_bytes());
        Ok(Value::Bool(x.len() == y.len() && bool::from(x.ct_eq(y))))
    });
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::Mac;
    let mut mac = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// Case-insensitive hex to bytes; `None` for odd length or a non-hex digit.
fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    text.as_bytes().chunks(2).map(|p| Some(digit(p[0])? * 16 + digit(p[1])?)).collect()
}

// ===================================================================== time

struct DateTimeObj(chrono::DateTime<chrono::Utc>);
native!(DateTimeObj, "DateTime");

fn dt_of(v: &Value) -> R<chrono::DateTime<chrono::Utc>> {
    downcast::<DateTimeObj>(v).map(|d| d.0).ok_or_else(|| semantic("expected a DateTime"))
}

fn dt(v: chrono::DateTime<chrono::Utc>) -> Value {
    Value::Native(Rc::new(DateTimeObj(v)))
}

fn register_time(r: &mut Registry) {
    use chrono::{Datelike, Timelike};
    for n in ["time::now", "time::utc_now"] {
        r.func(n, |it, _| {
            let ns = it.wall_ns();
            Ok(dt(chrono::DateTime::from_timestamp((ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as u32).unwrap_or_default()))
        });
    }
    r.func("time::parse_rfc3339", |_, a| {
        Ok(match chrono::DateTime::parse_from_rfc3339(arg_str(&a, 0, "parse_rfc3339")?.as_str()) {
            Ok(d) => Value::ok(dt(d.with_timezone(&chrono::Utc))),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    r.func("time::parse", |_, a| {
        let (text, fmt) = (arg_str(&a, 0, "parse")?, arg_str(&a, 1, "parse")?);
        let parsed = chrono::DateTime::parse_from_str(&text, &fmt)
            .map(|d| d.with_timezone(&chrono::Utc))
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(&text, &fmt).map(|n| n.and_utc()));
        Ok(match parsed {
            Ok(d) => Value::ok(dt(d)),
            Err(e) => Value::err(s(&e.to_string())),
        })
    });
    r.func("time::to_rfc3339", |_, a| Ok(s(&dt_of(&arg(&a, 0, "to_rfc3339")?)?.to_rfc3339())));
    r.func("time::format", |_, a| Ok(s(&dt_of(&arg(&a, 0, "format")?)?.format(arg_str(&a, 1, "format")?.as_str()).to_string())));
    r.native("DateTime", "timestamp", |_, v, _| Ok(Value::Int(dt_of(v)?.timestamp() as i128, IntTy::I64)));
    r.native("DateTime", "timestamp_millis", |_, v, _| Ok(Value::Int(dt_of(v)?.timestamp_millis() as i128, IntTy::I64)));
    r.native("DateTime", "format", |_, v, a| Ok(s(&dt_of(v)?.format(arg_str(&a, 0, "format")?.as_str()).to_string())));
    r.native("DateTime", "to_rfc3339", |_, v, _| Ok(s(&dt_of(v)?.to_rfc3339())));
    r.native("DateTime", "year", |_, v, _| Ok(Value::Int(dt_of(v)?.year() as i128, IntTy::I64)));
    r.native("DateTime", "month", |_, v, _| Ok(Value::Int(dt_of(v)?.month() as i128, IntTy::I64)));
    r.native("DateTime", "day", |_, v, _| Ok(Value::Int(dt_of(v)?.day() as i128, IntTy::I64)));
    r.native("DateTime", "hour", |_, v, _| Ok(Value::Int(dt_of(v)?.hour() as i128, IntTy::I64)));
    r.native("DateTime", "minute", |_, v, _| Ok(Value::Int(dt_of(v)?.minute() as i128, IntTy::I64)));
    r.native("DateTime", "second", |_, v, _| Ok(Value::Int(dt_of(v)?.second() as i128, IntTy::I64)));
    r.native("DateTime", "add_days", |_, v, a| Ok(dt(dt_of(v)? + chrono::Duration::days(arg_int(&a, 0, "add_days")? as i64))));
    r.native("DateTime", "add_hours", |_, v, a| Ok(dt(dt_of(v)? + chrono::Duration::hours(arg_int(&a, 0, "add_hours")? as i64))));
    r.native("DateTime", "add_minutes", |_, v, a| Ok(dt(dt_of(v)? + chrono::Duration::minutes(arg_int(&a, 0, "add_minutes")? as i64))));
    r.native("DateTime", "add_seconds", |_, v, a| Ok(dt(dt_of(v)? + chrono::Duration::seconds(arg_int(&a, 0, "add_seconds")? as i64))));
    r.native("DateTime", "clone", |_, v, _| Ok(v.clone()));
    r.func("time::duration_days", |_, a| Ok(super::time::duration(arg_int(&a, 0, "duration_days")? * 86_400 * 1_000_000_000)));
    r.func("time::duration_hours", |_, a| Ok(super::time::duration(arg_int(&a, 0, "duration_hours")? * 3_600 * 1_000_000_000)));
    r.func("time::duration_minutes", |_, a| Ok(super::time::duration(arg_int(&a, 0, "duration_minutes")? * 60 * 1_000_000_000)));
    r.func("time::duration_seconds", |_, a| Ok(super::time::duration(arg_int(&a, 0, "duration_seconds")? * 1_000_000_000)));
    r.func("time::parse_duration_ms", |_, a| Ok(match parse_duration_ms(arg_str(&a, 0, "parse_duration_ms")?.as_str()) {
        Ok(n) => Value::ok(Value::Int(n as i128, IntTy::I64)),
        Err(m) => Value::err(s(&m)),
    }));
    r.func("time::format_duration_ms", |_, a| Ok(s(&format_duration_ms(arg_int(&a, 0, "format_duration_ms")? as i64))));
}

fn parse_duration_ms(text: &str) -> Result<i64, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("empty duration".to_string());
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse::<i64>().map_err(|_| "invalid duration number".to_string());
    }
    let b = t.as_bytes();
    let (mut total, mut i, mut saw) = (0i64, 0usize, false);
    while i < b.len() {
        let st = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == st {
            return Err("expected number in duration".to_string());
        }
        let n: i64 = t[st..i].parse().map_err(|_| "invalid duration number".to_string())?;
        if i >= b.len() {
            return Err("expected unit after number".to_string());
        }
        let us = i;
        while i < b.len() && !b[i].is_ascii_digit() {
            i += 1;
        }
        let mult = match t[us..i].to_ascii_lowercase().as_str() {
            "ms" => 1,
            "s" => 1000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return Err("unknown duration unit".to_string()),
        };
        total = total.saturating_add(n.saturating_mul(mult));
        saw = true;
    }
    if !saw {
        return Err("invalid duration".to_string());
    }
    Ok(total)
}

fn format_duration_ms(ms: i64) -> String {
    if ms <= 0 {
        return "0ms".to_string();
    }
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let mut rem = ms;
    let h = rem / 3_600_000;
    rem -= h * 3_600_000;
    let m = rem / 60_000;
    rem -= m * 60_000;
    let sec = rem / 1000;
    rem -= sec * 1000;
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if sec > 0 {
        out.push_str(&format!("{sec}s"));
    }
    if rem > 0 {
        out.push_str(&format!("{rem}ms"));
    }
    out
}

#[cfg(test)]
mod json_ops_tests {
    use super::*;

    fn inner(e: &crate::interpreter::value::EnumVal) -> Value {
        match &e.payload {
            crate::interpreter::value::Payload::Tuple(v) => v[0].clone(),
            _ => panic!("no payload"),
        }
    }

    /// Nodes copied out of the document behind `v` so far.
    fn copied_from(v: &Value) -> u64 {
        downcast::<JsonObj>(v).expect("a json::Value").1.get()
    }

    /// Every read accessor borrows the document and copies only the part it hands back. Each of the 15 is called on the
    /// whole document and on every item of a 400-item array. The copies are then exactly: `get_index` copies the item
    /// (6 nodes: object, id, name, tags and its two numbers), `get` copies `id` (1), `name` (1) and `tags` (3), so 11
    /// per item and nothing for the other 12 accessors. An accessor that went through `json_of` would copy its whole
    /// receiver (2401 nodes for the document, 6 for an item) and break the equality. Each object counts the copies taken out
    /// of it, so the total is the sum over the document and the items fetched from it.
    #[test]
    fn every_read_accessor_copies_only_what_it_returns() {
        let reg = Registry::standard();
        let mut it = Interpreter::new_capturing();
        let mut call = |p: &str, args: Vec<Value>| {
            reg.function(p).unwrap_or_else(|| panic!("no {p}"))(&mut it, args).unwrap()
        };
        let n = 400usize;
        let text: String = format!(
            "[{}]",
            (0..n)
                .map(|i| format!(
                    "{{\"id\":{i},\"name\":\"item{i}\",\"tags\":[{},{}]}}",
                    i % 5,
                    i % 7
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        let doc = match call("json::parse", vec![Value::str(text)]) {
            Value::Enum(e) => inner(&e),
            other => panic!("parse gave {}", other.type_name()),
        };
        assert_eq!(json_ref(&doc, json_nodes).unwrap(), 6 * n as u64 + 1);
        let some = |v: Value| match v {
            Value::Enum(e) => inner(&e),
            other => panic!("expected Some, found {}", other.type_name()),
        };
        let key = |k: &str| Value::str(k.to_string());
        let mut items = Vec::new();
        // the whole document: nothing is copied
        for p in [
            "is_object",
            "is_array",
            "is_string",
            "is_number",
            "is_bool",
            "is_null",
        ] {
            call(&format!("json::{p}"), vec![doc.clone()]);
        }
        call("json::len", vec![doc.clone()]);
        call("json::is_empty", vec![doc.clone()]);
        call("json::keys", vec![doc.clone()]);
        call("json::as_str", vec![doc.clone()]);
        call("json::as_i64", vec![doc.clone()]);
        call("json::as_f64", vec![doc.clone()]);
        call("json::as_bool", vec![doc.clone()]);
        call("json::get", vec![doc.clone(), key("id")]);
        assert_eq!(
            copied_from(&doc),
            0,
            "an accessor copied the whole document"
        );
        for k in 0..n {
            let item = some(call("json::get_index", vec![doc.clone(), Value::usize(k)]));
            items.push(item.clone());
            for p in [
                "is_object",
                "is_array",
                "is_string",
                "is_number",
                "is_bool",
                "is_null",
            ] {
                call(&format!("json::{p}"), vec![item.clone()]);
            }
            call("json::len", vec![item.clone()]);
            call("json::is_empty", vec![item.clone()]);
            call("json::keys", vec![item.clone()]);
            let id = some(call("json::get", vec![item.clone(), key("id")]));
            let name = some(call("json::get", vec![item.clone(), key("name")]));
            some(call("json::get", vec![item.clone(), key("tags")]));
            call("json::as_i64", vec![id.clone()]);
            call("json::as_f64", vec![id]);
            call("json::as_str", vec![name]);
            call("json::as_bool", vec![item]);
        }
        let total = copied_from(&doc) + items.iter().map(copied_from).sum::<u64>();
        assert_eq!(total, 11 * n as u64);
    }
}
