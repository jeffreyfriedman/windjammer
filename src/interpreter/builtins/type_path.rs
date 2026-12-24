//! `Type::m(x, ..)` on a built-in type: `m` is a function of the type the path names, as in Rust. It is never looked up on
//! the type of the first argument: `String::len(xs)` is a type mismatch, not the length of the list, and a name `String`
//! does not have is reported on `String`.
//!
//! Which types have such paths, what their values are and which methods they declare all come from the registry
//! ([`Shape`], declared where each type is registered), never from the spelling of the type's name.

use super::*;
use crate::interpreter::place::{deref_value, strip_refs};
use crate::parser::Expression;
use crate::stdlib_surface::removed_names;

/// The trait methods `Box<T>`, `Rc<T>` and `Arc<T>` implement by forwarding to `T` (`Clone`, `ToString` through
/// `Display`, `PartialEq`, `Ord`, `AsRef`). Every other name on a pointer's path is a function of the pointer itself
/// (`Rc::strong_count`), registered as such, or is not there: a compiled build refuses `Box::len(xs)` (E0599), since
/// a path does not look through `Deref` as a method call does.
const POINTER_TRAIT_METHODS: [&str; 5] = ["clone", "to_string", "eq", "cmp", "as_ref"];

/// `Type::method` of a built-in type, as [`Interpreter::builtin_type_path`] finds it.
#[derive(Clone, Copy)]
pub(crate) struct TypePath<'p> {
    ty: &'p str,
    method: &'p str,
    shape: Shape,
}

/// Is `v` a value of a type of shape `shape`? `v` has its references followed; an `Rc` is followed too, except for
/// [`Shape::Shared`] (a `&Rc<String>` is a `&String` to a function that takes one, as deref coercion makes it).
fn holds(shape: Shape, v: &Value) -> bool {
    match shape {
        Shape::Kind(k) => Kind::of(v) == k,
        Shape::Cell(c) => matches!(v, Value::Cell(k, ..) if *k == c),
        Shape::Weak => matches!(v, Value::Weak(_)),
        Shape::Shared => matches!(v, Value::Rc(_)),
        // a box is the value it holds: nothing at run time tells the two apart
        Shape::Box => true,
        Shape::Native(name) => match v {
            Value::Native(n) => n.type_name() == name,
            Value::Struct(s) => &*s.name == name,
            _ => false,
        },
    }
}

impl Registry {
    /// Does `ty::method` name a function registered for that very type (`String::from`)? A free function of the same name
    /// (`max` for `i64::max`) is another item.
    fn has_type_function(&self, ty: &str, method: &str) -> bool {
        self.funcs.contains_key(format!("{ty}::{method}").as_str())
    }

    /// The method `method` a type of shape `shape` declares, as `x.method()` finds it on a value of that type.
    fn type_method(&self, shape: Shape, method: &str) -> Option<MethodImpl> {
        match shape {
            Shape::Kind(k) => self.method(k, method),
            Shape::Cell(_) => self.method(Kind::Cell, method),
            Shape::Weak => self.method(Kind::Rc, method),
            Shape::Box | Shape::Shared => POINTER_TRAIT_METHODS
                .contains(&method)
                .then(|| self.method(Kind::Any, method))
                .flatten(),
            Shape::Native(name) => self
                .native_method(name, method)
                .map(MethodImpl::Pure)
                .or_else(|| self.method(Kind::Any, method)),
        }
    }
}

impl Interpreter {
    /// `path` as `Type::method` of a built-in type the registry declares a [`Shape`] for, when no function is registered
    /// for it and no user type has that name.
    pub(crate) fn builtin_type_path<'p>(&self, path: &'p str) -> Option<TypePath<'p>> {
        let (owner, method) = path.rsplit_once("::")?;
        let ty = owner.rsplit("::").next().unwrap_or(owner);
        if !self.builtins.has_type(ty)
            || self.structs.contains_key(ty)
            || self.enums.contains_key(ty)
            || self.builtins.has_type_function(ty, method)
        {
            return None;
        }
        let shape = self.builtins.shape_of(ty)?;
        Some(TypePath { ty, method, shape })
    }

    /// [`Self::builtin_type_path`] for a path that names an imported type (`HashMap::len(m)`): the core types and the
    /// pointers, whose receiver a compiled build borrows by itself. It refuses `Duration::as_secs(d)` without `&`, so a
    /// host type stays unimplemented here.
    pub(crate) fn imported_type_path<'p>(&self, path: &'p str) -> Option<TypePath<'p>> {
        self.builtin_type_path(path)
            .filter(|at| matches!(at.shape, Shape::Kind(_) | Shape::Box | Shape::Shared))
    }

    /// Call `ty::method(arguments)`, both from [`Self::builtin_type_path`], with at least one argument.
    pub(crate) fn call_type_path(
        &mut self,
        path: &str,
        TypePath { ty, method, shape }: TypePath<'_>,
        arguments: &'static [(Option<String>, &'static Expression<'static>)],
    ) -> R {
        if ty == removed_names::STRING_DECODE_OWNER
            && removed_names::string_decode(method).is_some()
        {
            return Err(semantic(removed_names::removed_decode_message(method)));
        }
        let imp = self.builtins.type_method(shape, method);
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
        let no_method = || {
            semantic(format!(
                "no method named `{method}` found for value of type `{ty}`"
            ))
        };
        let first = args.remove(0);
        if matches!(shape, Shape::Box | Shape::Shared) {
            // a pointer's path has the pointer's own functions and the trait methods it forwards, never `T`'s methods
            if imp.is_none() {
                return Err(no_method());
            }
            let held = strip_refs(first)?;
            if !holds(shape, &held) {
                return Err(semantic(format!(
                    "mismatched types: expected `{ty}`, found `{}`",
                    held.type_name()
                )));
            }
            // `Rc::eq(&a, &b)`: every argument is a pointer to the value the forwarded method reads
            let recv = deref_value(held)?;
            let args = args.into_iter().map(deref_value).collect::<R<Vec<_>>>()?;
            return self.call_method_value(recv, method, args, None);
        }
        let place = match &first {
            Value::Ref(p) => Some(self.chase(*p.clone())?),
            _ => None,
        };
        let recv = deref_value(first)?;
        if holds(shape, &recv) {
            if writes && place.is_none() {
                return Err(semantic(format!(
                    "mismatched types: expected `&mut {ty}`, found `{}`",
                    recv.type_name()
                )));
            }
            return self.call_method_value(recv, method, args, place);
        }
        Err(match imp {
            Some(_) => semantic(format!(
                "mismatched types: expected `{ty}`, found `{}`",
                recv.type_name()
            )),
            None => no_method(),
        })
    }
}
