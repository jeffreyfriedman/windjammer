//! `Type::m(x, ..)` on a built-in type: `m` is a function of the type the path names, as in Rust. It is never looked up on
//! the type of the first argument: `String::len(xs)` is a type mismatch, not the length of the list, and a name `String`
//! does not have is reported on `String`.

use super::*;
use crate::interpreter::place::deref_value;
use crate::parser::Expression;
use crate::stdlib_surface::removed_names;

/// The kind whose methods the core type `ty` has. `None`: a host type (`Duration`, `Router`), whose values carry its name.
fn kind_of_type(ty: &str) -> Option<Kind> {
    Some(match ty {
        "String" | "str" => Kind::Str,
        "Vec" | "VecDeque" => Kind::Vec,
        "HashMap" | "BTreeMap" => Kind::Map,
        "HashSet" | "BTreeSet" => Kind::Set,
        "Option" => Kind::Option,
        "Result" => Kind::Result,
        "char" => Kind::Char,
        "bool" => Kind::Bool,
        "f32" | "f64" | "float" => Kind::Float,
        _ if IntTy::from_name(ty).is_some() => Kind::Int,
        _ if ty.starts_with("Atomic") => Kind::Cell,
        _ => return None,
    })
}

/// `Box`, `Rc` and `Arc` are transparent to a method call: the receiver is the value they hold.
fn is_pointer(ty: &str) -> bool {
    matches!(ty, "Box" | "Rc" | "Arc")
}

/// Is `v` (references and shared pointers already followed) a value of the type `ty`?
fn is_value_of(ty: &str, v: &Value) -> bool {
    if is_pointer(ty) {
        return true;
    }
    match kind_of_type(ty) {
        Some(Kind::Cell) => matches!(v, Value::Cell(CellKind::Atomic, ..)),
        Some(k) => Kind::of(v) == k,
        None => {
            let name = v.type_name();
            // a capability's value is named `CapNet`, its type `Net`
            name.rsplit("::").next() == Some(ty) || name.strip_prefix("Cap") == Some(ty)
        }
    }
}

impl Registry {
    /// Does `ty::method` name a function registered for that very type (`String::from`)? A free function of the same name
    /// (`max` for `i64::max`) is another item.
    fn has_type_function(&self, ty: &str, method: &str) -> bool {
        self.funcs.contains_key(format!("{ty}::{method}").as_str())
    }

    /// The method `method` of the type `ty`, as `x.method()` finds it on a value of that type.
    fn type_method(&self, ty: &str, method: &str) -> Option<MethodImpl> {
        match kind_of_type(ty) {
            Some(k) => self.method(k, method),
            None => self
                .native_method(ty, method)
                .map(MethodImpl::Pure)
                .or_else(|| self.method(Kind::Any, method)),
        }
    }
}

impl Interpreter {
    /// The type and method of `path` when it is `Type::method` of a built-in type and no function is registered for it.
    pub(crate) fn builtin_type_path<'p>(&self, path: &'p str) -> Option<(&'p str, &'p str)> {
        let (owner, method) = path.rsplit_once("::")?;
        let ty = owner.rsplit("::").next().unwrap_or(owner);
        let is_type = self.builtins.has_type(ty)
            && (kind_of_type(ty).is_some() || ty.starts_with(|c: char| c.is_ascii_uppercase()));
        let user_type = self.structs.contains_key(ty) || self.enums.contains_key(ty);
        (is_type && !user_type && !self.builtins.has_type_function(ty, method))
            .then_some((ty, method))
    }

    /// [`Self::builtin_type_path`] for a path that names an imported type (`HashMap::len(m)`): the types whose receiver a
    /// compiled build borrows by itself. It refuses `Duration::as_secs(d)` without `&`, so that stays unimplemented here.
    pub(crate) fn imported_type_path<'p>(&self, path: &'p str) -> Option<(&'p str, &'p str)> {
        self.builtin_type_path(path)
            .filter(|(ty, _)| !matches!(kind_of_type(ty), None | Some(Kind::Cell)))
    }

    /// Call `ty::method(arguments)`, both from [`Self::builtin_type_path`], with at least one argument.
    pub(crate) fn call_type_path(
        &mut self,
        path: &str,
        (ty, method): (&str, &str),
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
    ) -> R {
        if ty == removed_names::STRING_DECODE_OWNER
            && removed_names::string_decode(method).is_some()
        {
            return Err(semantic(removed_names::removed_decode_message(method)));
        }
        let imp = self.builtins.type_method(ty, method);
        // a method that writes its receiver takes `&mut T`: the place itself, so the write is the caller's
        let writes = matches!(imp, Some(MethodImpl::Mut(_) | MethodImpl::Place(_)));
        let mut args = match arguments.split_first() {
            Some(((_, first), rest)) if writes => {
                let first = self.eval_raw(first)?;
                let mut args = self.eval_args(rest, None, false)?;
                args.insert(0, first);
                args
            }
            _ => self.eval_args(arguments, None, false)?,
        };
        // conversions (`u8::try_from(x)`, `i64::from_str_radix(s, 16)`) take another type than their own
        if let Some(r) = assoc_numeric(self, path, &args) {
            return r;
        }
        let first = args.remove(0);
        let place = match &first {
            Value::Ref(p) => Some(self.chase(*p.clone())?),
            _ => None,
        };
        let recv = deref_value(first)?;
        if is_value_of(ty, &recv) {
            if writes && place.is_none() {
                return Err(semantic(format!(
                    "mismatched types: expected `&mut {ty}`, found `{}`",
                    recv.type_name()
                )));
            }
            return self.call_method_value(recv, method, args, place);
        }
        Err(semantic(match imp {
            Some(_) => format!(
                "mismatched types: expected `{ty}`, found `{}`",
                recv.type_name()
            ),
            None => format!("no method named `{method}` found for value of type `{ty}`"),
        }))
    }
}
