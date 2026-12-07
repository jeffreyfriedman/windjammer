//! The body of a `Value::Vec`: a `Vec<Value>`, or, for a vector whose elements are all scalars of one
//! type (`bool`, an integer width that fits `i64`, `f64`), the scalars packed (1 or 8 bytes each instead
//! of a 32-byte `Value`).
//!
//! Every reader that wants `&[Value]` gets one (`Deref`): a packed body unpacks into a cache the first
//! time and keeps it until the next write; every writer that wants `&mut Vec<Value>` (`DerefMut`) unpacks
//! the body for good. The hot paths (`len`, element reads and stores, `push`, the machine-code loop
//! helpers) work on the packed form directly through the inherent methods below, so a packed vector
//! answers every question exactly as the unpacked one does.

use super::int::IntTy;
use super::value::{FloatTy, Value};
use std::cell::OnceCell;

#[derive(Clone, Debug)]
pub enum Packed {
    Bool(Vec<bool>),
    /// Values of width `t` (a width whose values fit `i64`: not `u64`/`usize`/`i128`/`u128`).
    Int(Vec<i64>, IntTy),
    Float(Vec<f64>, FloatTy),
    /// `u8` elements, one byte each (a 2048x2048 RGBA map is 16 MB, not 128 MB of `i64`). Built by the crate-host wire
    /// decoder; every element reads back as `Value::Int(x, U8)`.
    Bytes(Vec<u8>),
    /// `f32` elements, four bytes each, bit-exact (NaN payloads and signs survive). Built by the wire decoder and
    /// `to_f32s`; every element reads back as `Value::Float(carrier, F32)`.
    F32(Vec<f32>),
}

#[derive(Clone, Debug)]
pub enum VecBody {
    Values(Vec<Value>),
    Packed(Packed, OnceCell<Vec<Value>>),
}

/// The element type a `Vec<..>` parameter asks for, when `VecBody::retagged` serves it: `f64` and the integer widths
/// (not `f32`: it rounds, so it keeps the generic coercion).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retag {
    F64,
    Int(IntTy),
}

/// The `f32` a carrier holds, bit for bit (a NaN keeps its sign and payload; see `value::carrier_to_f32_bits`).
pub fn carrier_f32(f: f64) -> f32 {
    f32::from_bits(super::value::carrier_to_f32_bits(f))
}

/// The carrier of an `f32`, bit for bit.
pub fn f32_carrier(x: f32) -> f64 {
    super::value::f32_bits_to_carrier(x.to_bits())
}

fn int_packable(t: IntTy) -> bool {
    !matches!(t, IntTy::U64 | IntTy::Usize | IntTy::I128 | IntTy::U128)
}

impl Packed {
    fn len(&self) -> usize {
        match self {
            Packed::Bool(v) => v.len(),
            Packed::Int(v, _) => v.len(),
            Packed::Float(v, _) => v.len(),
            Packed::Bytes(v) => v.len(),
            Packed::F32(v) => v.len(),
        }
    }

    fn get(&self, i: usize) -> Option<Value> {
        Some(match self {
            Packed::Bool(v) => Value::Bool(*v.get(i)?),
            Packed::Int(v, t) => Value::Int(*v.get(i)? as i128, *t),
            Packed::Float(v, t) => Value::Float(*v.get(i)?, *t),
            Packed::Bytes(v) => Value::Int(*v.get(i)? as i128, IntTy::U8),
            Packed::F32(v) => Value::Float(f32_carrier(*v.get(i)?), FloatTy::F32),
        })
    }

    fn unpack(&self) -> Vec<Value> {
        match self {
            Packed::Bool(v) => v.iter().map(|b| Value::Bool(*b)).collect(),
            Packed::Int(v, t) => v.iter().map(|x| Value::Int(*x as i128, *t)).collect(),
            Packed::Float(v, t) => v.iter().map(|x| Value::Float(*x, *t)).collect(),
            Packed::Bytes(v) => v.iter().map(|x| Value::Int(*x as i128, IntTy::U8)).collect(),
            Packed::F32(v) => v.iter().map(|x| Value::Float(f32_carrier(*x), FloatTy::F32)).collect(),
        }
    }

    /// An empty packing for `x`'s type, if it has one.
    fn for_value(x: &Value) -> Option<Packed> {
        Some(match x {
            Value::Bool(_) => Packed::Bool(Vec::new()),
            Value::Int(i, t) if int_packable(*t) && i64::try_from(*i).is_ok() => Packed::Int(Vec::new(), *t),
            Value::Float(_, t) => Packed::Float(Vec::new(), *t),
            _ => return None,
        })
    }

    /// Store `x` at `i` (or append it when `i == len`) if it has this packing's exact type.
    fn put(&mut self, i: usize, x: &Value) -> bool {
        fn at<T>(v: &mut Vec<T>, i: usize, x: T) -> bool {
            if i < v.len() {
                v[i] = x;
            } else {
                v.push(x);
            }
            true
        }
        match (self, x) {
            (Packed::Bool(v), Value::Bool(b)) => at(v, i, *b),
            (Packed::Int(v, t), Value::Int(n, u)) if t == u => match i64::try_from(*n) {
                Ok(n) => at(v, i, n),
                Err(_) => false,
            },
            // an untyped float literal stored into an `f64` packing is an `f64` element (vecretag.md, item 6)
            (Packed::Float(v, t), Value::Float(f, u)) if t == u || (*t == FloatTy::F64 && *u == FloatTy::Lit) => at(v, i, *f),
            (Packed::Bytes(v), Value::Int(n, IntTy::U8)) => match u8::try_from(*n) {
                Ok(n) => at(v, i, n),
                Err(_) => false,
            },
            (Packed::F32(v), Value::Float(f, FloatTy::F32)) => at(v, i, carrier_f32(*f)),
            _ => false,
        }
    }
}

impl Default for VecBody {
    fn default() -> VecBody {
        VecBody::Values(Vec::new())
    }
}

impl From<Vec<Value>> for VecBody {
    fn from(v: Vec<Value>) -> VecBody {
        VecBody::Values(v)
    }
}

impl std::ops::Deref for VecBody {
    type Target = Vec<Value>;
    fn deref(&self) -> &Vec<Value> {
        match self {
            VecBody::Values(v) => v,
            VecBody::Packed(p, cache) => cache.get_or_init(|| p.unpack()),
        }
    }
}

impl std::ops::DerefMut for VecBody {
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        if let VecBody::Packed(p, cache) = self {
            let vals = cache.take().unwrap_or_else(|| p.unpack());
            *self = VecBody::Values(vals);
        }
        match self {
            VecBody::Values(v) => v,
            VecBody::Packed(..) => unreachable!("unpacked above"),
        }
    }
}

impl VecBody {
    /// A body that holds `p` (no `Value` is built until something asks for the unpacked view).
    pub fn from_packed(p: Packed) -> VecBody {
        VecBody::Packed(p, OnceCell::new())
    }

    /// The number of elements (no unpacking).
    pub fn len(&self) -> usize {
        match self {
            VecBody::Values(v) => v.len(),
            VecBody::Packed(p, _) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Element `i`, by value (no unpacking).
    pub fn get_value(&self, i: usize) -> Option<Value> {
        match self {
            VecBody::Values(v) => v.get(i).map(Value::dup),
            VecBody::Packed(p, _) => p.get(i),
        }
    }

    /// The same elements with every untyped literal tagged as the element type `to` of the `Vec<..>` parameter the
    /// vector is about to be coerced to (same values, new tags), as a NEW body. `None`: no element is an untyped
    /// literal of that family, a non-scalar or another width is present, or an integer literal does not fit `to`
    /// (the generic coercion then runs, and raises its range error). See `docs/design/interp-soundness/vecretag.md`.
    /// `first_is(coerce::needs_coerce)` without building the first element of a packed body: a packed body's elements
    /// all carry its width, so its first needs a coercion exactly when the width is the untyped literal's.
    pub fn first_needs_coerce(&self) -> bool {
        match self {
            VecBody::Packed(Packed::Int(v, t), _) => *t == IntTy::Lit && !v.is_empty(),
            VecBody::Packed(Packed::Float(v, t), _) => *t == FloatTy::Lit && !v.is_empty(),
            VecBody::Packed(Packed::Bool(_) | Packed::Bytes(_) | Packed::F32(_), _) => false,
            VecBody::Values(v) => v.first().is_some_and(super::coerce::needs_coerce),
        }
    }

    pub fn retagged(&self, to: Retag) -> Option<VecBody> {
        match (self, to) {
            (VecBody::Packed(Packed::Float(v, FloatTy::Lit), _), Retag::F64) => {
                Some(VecBody::Packed(Packed::Float(v.clone(), FloatTy::F64), OnceCell::new()))
            }
            (VecBody::Packed(Packed::Int(v, IntTy::Lit), _), Retag::Int(t)) => {
                if !v.iter().all(|x| t.fits(*x as i128)) {
                    return None;
                }
                Some(if int_packable(t) {
                    VecBody::Packed(Packed::Int(v.clone(), t), OnceCell::new())
                } else {
                    VecBody::Values(v.iter().map(|x| Value::Int(*x as i128, t)).collect())
                })
            }
            (VecBody::Values(v), Retag::F64) if matches!(v.first(), Some(Value::Float(_, FloatTy::Lit))) => {
                let mut out = Vec::with_capacity(v.len());
                for x in v {
                    match x {
                        Value::Float(f, FloatTy::Lit | FloatTy::F64) => out.push(Value::Float(*f, FloatTy::F64)),
                        _ => return None,
                    }
                }
                Some(VecBody::Values(out))
            }
            (VecBody::Values(v), Retag::Int(t)) if matches!(v.first(), Some(Value::Int(_, IntTy::Lit))) => {
                let mut out = Vec::with_capacity(v.len());
                for x in v {
                    match x {
                        Value::Int(n, IntTy::Lit) if t.fits(*n) => out.push(Value::Int(*n, t)),
                        Value::Int(n, u) if *u == t => out.push(Value::Int(*n, t)),
                        _ => return None,
                    }
                }
                Some(VecBody::Values(out))
            }
            _ => None,
        }
    }

    /// Whether `f` holds of the first element, WITHOUT materializing a packed body's `Vec<Value>` cache (a `first()`
    /// through `Deref` unpacks the whole body, O(n), again after every push that clears the cache).
    pub fn first_is(&self, f: impl Fn(&Value) -> bool) -> bool {
        match self {
            VecBody::Packed(p, _) => p.get(0).map_or(false, |x| f(&x)),
            VecBody::Values(v) => v.first().map_or(false, f),
        }
    }

    /// Whether the unpacked `Vec<Value>` view has been materialized (a packed body only).
    #[cfg(test)]
    pub fn unpacked_cache_built(&self) -> bool {
        matches!(self, VecBody::Packed(_, c) if c.get().is_some())
    }

    /// The packed scalars, if the body is packed.
    pub fn packed(&self) -> Option<&Packed> {
        match self {
            VecBody::Packed(p, _) => Some(p),
            VecBody::Values(_) => None,
        }
    }

    /// `self[i] = x` as a plain replacement (`i < len`); a value the packing cannot hold unpacks first.
    pub fn set_value(&mut self, i: usize, x: Value) {
        if let VecBody::Packed(p, cache) = self {
            if p.put(i, &x) {
                cache.take();
                return;
            }
        }
        (**self)[i] = x;
    }

    /// `push`: an empty vector starts packed when `x` is a packable scalar; a packed one stays packed
    /// while the elements keep its type.
    pub fn push_value(&mut self, x: Value) {
        match self {
            VecBody::Values(v) if v.is_empty() => {
                if let Some(mut p) = Packed::for_value(&x) {
                    p.put(0, &x);
                    *self = VecBody::Packed(p, OnceCell::new());
                    return;
                }
                v.push(x);
            }
            VecBody::Packed(p, cache) => {
                let n = p.len();
                if p.put(n, &x) {
                    cache.take();
                    return;
                }
                (**self).push(x);
            }
            VecBody::Values(v) => v.push(x),
        }
    }
}
