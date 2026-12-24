//! Values that cross into and out of a shared `*_core` module (one source in windjammer-runtime, also compiled here).
//!
//! The conversion is chosen by the Rust type alone, so a native written `Ok(core_value(some_core::f(&core_arg::<T>(..)?)))`
//! has no logic of its own: what the function does is in the core, once, for both engines. The one-body gate
//! (`scripts/wj/std_onebody_gate.wj`) accepts exactly that shape as one body.

use super::*;

/// A program value as the type a core function takes.
pub(super) trait FromValue: Sized {
    fn from_value(it: &mut Interpreter, v: Value, what: &str) -> R<Self>;
}

impl FromValue for String {
    fn from_value(_: &mut Interpreter, v: Value, what: &str) -> R<String> {
        match super::super::place::deref_value(v)? {
            Value::Str(s) => Ok((*s).clone()),
            other => Err(semantic(format!("`{what}` expects a string, found {}", other.type_name()))),
        }
    }
}

impl FromValue for usize {
    fn from_value(_: &mut Interpreter, v: Value, what: &str) -> R<usize> {
        arg_usize(&[v], 0, what)
    }
}

impl FromValue for i64 {
    fn from_value(_: &mut Interpreter, v: Value, what: &str) -> R<i64> {
        let n = arg_int(&[v], 0, what)?;
        i64::try_from(n).map_err(|_| panic_ctl(format!("`{what}`: value {n} is out of range for int")))
    }
}

impl FromValue for f64 {
    fn from_value(_: &mut Interpreter, v: Value, what: &str) -> R<f64> {
        arg_f64(&[v], 0, what)
    }
}

/// An element the core only moves around.
impl FromValue for Value {
    fn from_value(_: &mut Interpreter, v: Value, _: &str) -> R<Value> {
        Ok(v)
    }
}

impl<T: FromValue> FromValue for Vec<T> {
    fn from_value(it: &mut Interpreter, v: Value, what: &str) -> R<Vec<T>> {
        it.to_items(v)?.into_iter().map(|x| T::from_value(it, x, what)).collect()
    }
}

/// Argument `i` of the std function `what`, as the type the core function takes.
pub(super) fn core_arg<T: FromValue>(it: &mut Interpreter, a: &[Value], i: usize, what: &str) -> R<T> {
    let v = arg(a, i, what)?;
    T::from_value(it, v, what)
}

/// What a core function returned, as a program value.
pub(super) trait IntoValue {
    fn into_value(self) -> Value;
}

impl IntoValue for String {
    fn into_value(self) -> Value {
        Value::str(self)
    }
}

impl IntoValue for Value {
    fn into_value(self) -> Value {
        self
    }
}

impl IntoValue for u8 {
    fn into_value(self) -> Value {
        Value::Int(self.into(), IntTy::U8)
    }
}

impl IntoValue for usize {
    fn into_value(self) -> Value {
        Value::usize(self)
    }
}

impl IntoValue for i64 {
    fn into_value(self) -> Value {
        Value::Int(self.into(), IntTy::I64)
    }
}

impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value::float(self)
    }
}

impl IntoValue for bool {
    fn into_value(self) -> Value {
        Value::Bool(self)
    }
}

impl<T: IntoValue> IntoValue for Option<T> {
    fn into_value(self) -> Value {
        Value::option(self.map(core_value))
    }
}

impl<T: IntoValue> IntoValue for Vec<T> {
    fn into_value(self) -> Value {
        Value::vec(self.into_iter().map(core_value).collect())
    }
}

impl<A: IntoValue, B: IntoValue> IntoValue for (A, B) {
    fn into_value(self) -> Value {
        Value::tuple(vec![core_value(self.0), core_value(self.1)])
    }
}

impl<T: IntoValue, E: IntoValue> IntoValue for Result<T, E> {
    fn into_value(self) -> Value {
        self.map_or_else(|e| Value::err(core_value(e)), |v| Value::ok(core_value(v)))
    }
}

pub(super) fn core_value(v: impl IntoValue) -> Value {
    v.into_value()
}
