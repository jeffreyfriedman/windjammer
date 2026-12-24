//! The body of a `Value::Vec`: a `Vec<Value>`, or, for a vector whose elements are all scalars of one
//! type (`bool`, an integer width that fits `i64`, `f64`), the scalars packed (1 or 8 bytes each instead
//! of a 32-byte `Value`).
//!
//! Every reader that wants `&[Value]` gets one (`Deref`): a packed body unpacks into a cache the first
//! time and keeps it until the next write; every writer that wants `&mut Vec<Value>` (`DerefMut`) unpacks
//! the body for good. The hot paths (`len`, element reads and stores, `push`, the machine-code loop
//! helpers) work on the packed form directly through the inherent methods below, so a packed vector
//! answers every question exactly as the unpacked one does.
//!
//! **The write chokepoint.** The storage is private: every mutable access goes through a method of this module
//! (`DerefMut`, `set_value`, `push_value`, and the raw doors `packed_mut` / `values_mut` that machine code takes pointers
//! from), and each of them bumps the body's write generation `gen` once. A device mirror of a body (the GPU residency
//! design) is current while `(body_id, gen)` is unchanged. A raw door bumps when the pointer is handed out: the body is
//! uniquely owned while the pointer is live, so no launch reads it in between.
//! `tests/vecbody_chokepoint_test.rs` fails if code outside this module names the storage.
//!
//! **Identity.** `body_id` is 0 until something asks for it (`body_id()`), then a value from a process-wide counter
//! that is never reused. A clone (what `Rc::make_mut` makes of a shared body) is a new value and starts at 0 again,
//! so it can never be mistaken for its source. Addresses are never identities (a freed `Rc` address is reused).
//! Dropping a body that has an identity queues it (`take_dropped_bodies`), so residency can free its device mirror.

use super::int::IntTy;
use super::value::{FloatTy, Value};
use std::cell::{Cell, OnceCell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// The storage of a body (private: only this module's methods reach it, so every write passes the chokepoint).
#[derive(Clone, Debug)]
enum Repr {
    Values(Vec<Value>),
    Packed(Packed, OnceCell<Vec<Value>>),
}

/// A vector body: its storage, its identity for device mirrors and its write generation (see the module docs).
pub struct VecBody {
    repr: Repr,
    /// 0 until `body_id()` assigns one; never copied by `Clone`.
    id: Cell<u64>,
    /// Bumped once by every mutable access (the chokepoint methods below).
    gen: u64,
}

/// The source of `body_id`s: process-wide, starts at 1, never reused.
static NEXT_BODY_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Identities of dropped bodies that had one, until residency takes them. An interpreter's values stay on its
    /// thread, so its bodies are dropped there.
    static DROPPED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// The identities of the bodies dropped on this thread since the last call.
pub(crate) fn take_dropped_bodies() -> Vec<u64> {
    DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()))
}

impl Drop for VecBody {
    fn drop(&mut self) {
        let id = self.id.get();
        if id != 0 {
            // `try_with`: a body dropped while the thread is torn down has no device mirror left to free
            let _ = DROPPED.try_with(|d| d.borrow_mut().push(id));
        }
    }
}

impl Clone for VecBody {
    /// A copy is a new value: a fresh (unassigned) id, never the source's.
    fn clone(&self) -> VecBody {
        VecBody::of(self.repr.clone())
    }
}

impl std::fmt::Debug for VecBody {
    /// The storage only (identity and generation are bookkeeping, not part of the value).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.repr.fmt(f)
    }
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
        VecBody::of(Repr::Values(Vec::new()))
    }
}

impl From<Vec<Value>> for VecBody {
    fn from(v: Vec<Value>) -> VecBody {
        VecBody::of(Repr::Values(v))
    }
}

impl std::ops::Deref for VecBody {
    type Target = Vec<Value>;
    fn deref(&self) -> &Vec<Value> {
        match &self.repr {
            Repr::Values(v) => v,
            Repr::Packed(p, cache) => cache.get_or_init(|| p.unpack()),
        }
    }
}

impl std::ops::DerefMut for VecBody {
    /// A chokepoint door: unpacks for good and bumps `gen`.
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        self.bump();
        self.unpack_in_place()
    }
}

impl VecBody {
    fn of(repr: Repr) -> VecBody {
        VecBody { repr, id: Cell::new(0), gen: 0 }
    }

    /// The one place `gen` moves.
    fn bump(&mut self) {
        self.gen = self.gen.wrapping_add(1);
    }

    /// The storage as `Vec<Value>`, unpacking a packed body for good (no bump: the callers bump).
    fn unpack_in_place(&mut self) -> &mut Vec<Value> {
        if let Repr::Packed(p, cache) = &mut self.repr {
            let vals = cache.take().unwrap_or_else(|| p.unpack());
            self.repr = Repr::Values(vals);
        }
        match &mut self.repr {
            Repr::Values(v) => v,
            Repr::Packed(..) => unreachable!("unpacked above"),
        }
    }

    /// A body that holds `p` (no `Value` is built until something asks for the unpacked view).
    pub fn from_packed(p: Packed) -> VecBody {
        VecBody::of(Repr::Packed(p, OnceCell::new()))
    }

    /// This body's identity for device mirrors: assigned from the process-wide counter on first request, then fixed
    /// for the life of the body (a clone gets its own).
    pub fn body_id(&self) -> u64 {
        if self.id.get() == 0 {
            self.id.set(NEXT_BODY_ID.fetch_add(1, Ordering::Relaxed));
        }
        self.id.get()
    }

    /// The write generation: changes on every mutable access (a mirror recorded at another `gen` is stale).
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// The number of elements (no unpacking).
    pub fn len(&self) -> usize {
        match &self.repr {
            Repr::Values(v) => v.len(),
            Repr::Packed(p, _) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Element `i`, by value (no unpacking).
    pub fn get_value(&self, i: usize) -> Option<Value> {
        match &self.repr {
            Repr::Values(v) => v.get(i).map(Value::dup),
            Repr::Packed(p, _) => p.get(i),
        }
    }

    /// The same elements with every untyped literal tagged as the element type `to` of the `Vec<..>` parameter the
    /// vector is about to be coerced to (same values, new tags), as a NEW body. `None`: no element is an untyped
    /// literal of that family, a non-scalar or another width is present, or an integer literal does not fit `to`
    /// (the generic coercion then runs, and raises its range error). See `docs/design/interp-soundness/vecretag.md`.
    /// `first_is(coerce::needs_coerce)` without building the first element of a packed body: a packed body's elements
    /// all carry its width, so its first needs a coercion exactly when the width is the untyped literal's.
    pub fn first_needs_coerce(&self) -> bool {
        match &self.repr {
            Repr::Packed(Packed::Int(v, t), _) => *t == IntTy::Lit && !v.is_empty(),
            Repr::Packed(Packed::Float(v, t), _) => *t == FloatTy::Lit && !v.is_empty(),
            Repr::Packed(Packed::Bool(_) | Packed::Bytes(_) | Packed::F32(_), _) => false,
            Repr::Values(v) => v.first().is_some_and(super::coerce::needs_coerce),
        }
    }

    pub fn retagged(&self, to: Retag) -> Option<VecBody> {
        match (&self.repr, to) {
            (Repr::Packed(Packed::Float(v, FloatTy::Lit), _), Retag::F64) => {
                Some(VecBody::from_packed(Packed::Float(v.clone(), FloatTy::F64)))
            }
            (Repr::Packed(Packed::Int(v, IntTy::Lit), _), Retag::Int(t)) => {
                if !v.iter().all(|x| t.fits(*x as i128)) {
                    return None;
                }
                Some(if int_packable(t) {
                    VecBody::from_packed(Packed::Int(v.clone(), t))
                } else {
                    VecBody::from(v.iter().map(|x| Value::Int(*x as i128, t)).collect::<Vec<_>>())
                })
            }
            (Repr::Values(v), Retag::F64) if matches!(v.first(), Some(Value::Float(_, FloatTy::Lit))) => {
                let mut out = Vec::with_capacity(v.len());
                for x in v {
                    match x {
                        Value::Float(f, FloatTy::Lit | FloatTy::F64) => out.push(Value::Float(*f, FloatTy::F64)),
                        _ => return None,
                    }
                }
                Some(VecBody::from(out))
            }
            (Repr::Values(v), Retag::Int(t)) if matches!(v.first(), Some(Value::Int(_, IntTy::Lit))) => {
                let mut out = Vec::with_capacity(v.len());
                for x in v {
                    match x {
                        Value::Int(n, IntTy::Lit) if t.fits(*n) => out.push(Value::Int(*n, t)),
                        Value::Int(n, u) if *u == t => out.push(Value::Int(*n, t)),
                        _ => return None,
                    }
                }
                Some(VecBody::from(out))
            }
            _ => None,
        }
    }

    /// Whether `f` holds of the first element, WITHOUT materializing a packed body's `Vec<Value>` cache (a `first()`
    /// through `Deref` unpacks the whole body, O(n), again after every push that clears the cache).
    pub fn first_is(&self, f: impl Fn(&Value) -> bool) -> bool {
        match &self.repr {
            Repr::Packed(p, _) => p.get(0).is_some_and(|x| f(&x)),
            Repr::Values(v) => v.first().is_some_and(f),
        }
    }

    /// Whether the unpacked `Vec<Value>` view has been materialized (a packed body only).
    #[cfg(test)]
    pub fn unpacked_cache_built(&self) -> bool {
        matches!(&self.repr, Repr::Packed(_, c) if c.get().is_some())
    }

    /// The packed scalars, if the body is packed.
    pub fn packed(&self) -> Option<&Packed> {
        match &self.repr {
            Repr::Packed(p, _) => Some(p),
            Repr::Values(_) => None,
        }
    }

    /// The elements of an unpacked body (`None` for a packed one: no unpacking).
    pub fn values(&self) -> Option<&Vec<Value>> {
        match &self.repr {
            Repr::Values(v) => Some(v),
            Repr::Packed(..) => None,
        }
    }

    /// A chokepoint door for raw writers: the packed scalars of a packed body, for writing in place (its unpacked
    /// cache dropped). Bumps `gen` when it hands the storage out, so stores machine code later makes through a
    /// pointer taken from it are covered (the body is uniquely owned while the pointer is live).
    pub fn packed_mut(&mut self) -> Option<&mut Packed> {
        if !matches!(self.repr, Repr::Packed(..)) {
            return None;
        }
        self.bump();
        let Repr::Packed(p, cache) = &mut self.repr else { unreachable!("checked above") };
        cache.take();
        Some(p)
    }

    /// A chokepoint door for raw writers: the elements of an unpacked body, for writing in place (`None` for a packed
    /// one: no unpacking). Bumps `gen` when it hands the storage out, as `packed_mut` does.
    pub fn values_mut(&mut self) -> Option<&mut Vec<Value>> {
        if !matches!(self.repr, Repr::Values(_)) {
            return None;
        }
        self.bump();
        let Repr::Values(v) = &mut self.repr else { unreachable!("checked above") };
        Some(v)
    }

    /// `self[i] = x` as a plain replacement (`i < len`); a value the packing cannot hold unpacks first.
    pub fn set_value(&mut self, i: usize, x: Value) {
        self.bump();
        if let Repr::Packed(p, cache) = &mut self.repr {
            if p.put(i, &x) {
                cache.take();
                return;
            }
        }
        self.unpack_in_place()[i] = x;
    }

    /// `push`: an empty vector starts packed when `x` is a packable scalar; a packed one stays packed
    /// while the elements keep its type.
    pub fn push_value(&mut self, x: Value) {
        self.bump();
        match &mut self.repr {
            Repr::Values(v) if v.is_empty() => {
                if let Some(mut p) = Packed::for_value(&x) {
                    p.put(0, &x);
                    self.repr = Repr::Packed(p, OnceCell::new());
                    return;
                }
                v.push(x);
            }
            Repr::Packed(p, cache) => {
                let n = p.len();
                if p.put(n, &x) {
                    cache.take();
                    return;
                }
                self.unpack_in_place().push(x);
            }
            Repr::Values(v) => v.push(x),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn floats(v: &[f64]) -> VecBody {
        VecBody::from_packed(Packed::Float(v.to_vec(), FloatTy::F64))
    }

    /// Mutant `resnogen` (the index store does not bump) turns this red: a mirror would keep serving the old element.
    #[test]
    fn set_value_bumps_gen() {
        let mut b = floats(&[1.0, 2.0]);
        let g = b.gen();
        b.set_value(0, Value::Float(5.0, FloatTy::F64));
        assert_ne!(b.gen(), g, "a packed index store must move gen");
        let g = b.gen();
        b.set_value(1, Value::str("x"));
        assert_ne!(b.gen(), g, "a store that unpacks must move gen");
        assert_eq!(b.get_value(0).map(|x| format!("{x:?}")), Some(format!("{:?}", Value::Float(5.0, FloatTy::F64))));
    }

    #[test]
    fn every_write_door_bumps_gen() {
        let mut b = floats(&[1.0]);
        let g = b.gen();
        b.push_value(Value::Float(2.0, FloatTy::F64));
        assert_ne!(b.gen(), g, "push_value");
        let g = b.gen();
        b.packed_mut().expect("packed");
        assert_ne!(b.gen(), g, "packed_mut");
        let g = b.gen();
        let _ = &mut *b;
        assert_ne!(b.gen(), g, "DerefMut");
        let g = b.gen();
        b.values_mut().expect("unpacked by DerefMut");
        assert_ne!(b.gen(), g, "values_mut");
        let mut e = VecBody::default();
        let g = e.gen();
        e.push_value(Value::Bool(true));
        assert_ne!(e.gen(), g, "push_value onto an empty body");
    }

    #[test]
    fn reads_leave_gen_alone() {
        let b = floats(&[1.0, 2.0]);
        let g = b.gen();
        let _ = (b.len(), b.get_value(1), b.packed(), b.values(), b.first_is(|_| true), b.first_needs_coerce());
        let _ = &*b; // builds the unpacked cache
        assert_eq!(b.gen(), g);
    }

    #[test]
    fn packed_mut_drops_the_unpacked_cache() {
        let mut b = floats(&[1.0]);
        let _ = &*b;
        assert!(b.unpacked_cache_built());
        if let Some(Packed::Float(v, _)) = b.packed_mut() {
            v[0] = 9.0;
        }
        assert!(!b.unpacked_cache_built());
        assert_eq!(format!("{:?}", b[0]), format!("{:?}", Value::Float(9.0, FloatTy::F64)));
    }

    #[test]
    fn body_id_is_lazy_unique_and_stable() {
        let (a, b) = (floats(&[1.0]), floats(&[1.0]));
        assert_eq!(a.id.get(), 0, "no id until asked");
        let ia = a.body_id();
        assert_ne!(ia, 0);
        assert_eq!(a.body_id(), ia, "stable");
        assert_ne!(b.body_id(), ia, "never shared");
    }

    /// Mutant `resclonekeep` (a clone keeps its source's id) turns this red: a copy-on-write split, written and then
    /// read through the source's mirror, would read the source's bits.
    #[test]
    fn clone_gets_a_fresh_id() {
        let src = Rc::new(floats(&[1.0, 2.0]));
        let id = src.body_id();
        let mut copy = Rc::clone(&src);
        Rc::make_mut(&mut copy).set_value(0, Value::Float(7.0, FloatTy::F64));
        assert_ne!(copy.body_id(), id, "the split copy is a new value");
        assert_eq!(src.body_id(), id, "the source keeps its id");
        assert_eq!(format!("{:?}", src[0]), format!("{:?}", Value::Float(1.0, FloatTy::F64)));
    }

    #[test]
    fn debug_shows_the_storage_only() {
        assert_eq!(format!("{:?}", VecBody::default()), "Values([])");
        assert!(format!("{:?}", floats(&[1.0])).starts_with("Packed(Float([1.0], "));
    }
}
