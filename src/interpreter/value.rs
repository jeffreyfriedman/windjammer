//! Runtime value model.
//!
//! Values are immutable trees shared through `Rc` with copy-on-write mutation
//! (`Rc::make_mut`), so moving/cloning is cheap and `.clone()` is always independent.
//! Mutation through `&mut` goes through [`Place`] projections, never raw aliasing.
//! Integers carry their Rust width ([`IntTy`]).

use super::int::IntTy;
pub use super::iter::{Iter, IterState};
use crate::parser::{Expression, Type};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

pub type Slot = Rc<RefCell<Value>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatTy {
    F32,
    F64,
    Lit,
}

/// An `f32` value is carried as an `f64` that holds it exactly. A NaN keeps its 23-bit payload shifted left by 29, and
/// the carrier is built from the bits directly, never by an `f32 -> f64` conversion: that conversion sets the quiet
/// bit (x86 `cvtss2sd`), so a signalling NaN would come back as the quiet one (`f32::from_bits(0x7f800001).to_bits()`
/// must stay `0x7f800001`, as in compiled Rust, where both calls are transmutes).
pub fn f32_bits_to_carrier(bits: u32) -> f64 {
    if f32::from_bits(bits).is_nan() {
        f64::from_bits(((bits as u64 >> 31) << 63) | (0x7ffu64 << 52) | ((bits as u64 & 0x007f_ffff) << 29))
    } else {
        f32::from_bits(bits) as f64
    }
}

/// The inverse of `f32_bits_to_carrier`: the `f32` bits of a carrier. A NaN maps by bits (a signalling NaN stays
/// signalling); a payload that lives only below the f32 mantissa becomes the default quiet payload (the hardware
/// narrowing gives a quiet NaN there too, never an infinity).
pub fn carrier_to_f32_bits(f: f64) -> u32 {
    if f.is_nan() {
        let b = f.to_bits();
        let mant = ((b >> 29) & 0x007f_ffff) as u32;
        (((b >> 63) as u32) << 31) | 0x7f80_0000 | if mant == 0 { 0x0040_0000 } else { mant }
    } else {
        (f as f32).to_bits()
    }
}

/// The `f32` bits `to_f32s` gives an `f64` (or an f32 carrier): round to nearest-even for every non-NaN; a NaN becomes
/// a QUIET NaN that keeps its sign and the top 22 payload bits of its mantissa (f64 mantissa bits 50..29), all by bit
/// operations, never `as` (Rust leaves `as f32` of a NaN unspecified). The compiled runtime (`wj_to_f32s`) is identical.
pub fn f64_to_f32_bits_quiet(f: f64) -> u32 {
    if f.is_nan() {
        let b = f.to_bits();
        (((b >> 63) as u32) << 31) | 0x7fc0_0000 | (((b >> 29) & 0x003f_ffff) as u32)
    } else {
        (f as f32).to_bits()
    }
}

/// Round a carrier to f32 precision without disturbing a NaN (a move of an f32 value is not an operation: it must
/// not quiet a signalling NaN).
#[inline(always)]
pub fn round_f32_carrier(f: f64) -> f64 {
    if f.is_nan() {
        f
    } else {
        f as f32 as f64
    }
}

#[derive(Clone, Debug)]
pub struct StructVal {
    pub name: Rc<str>,
    pub fields: Vec<(Rc<str>, Value)>,
    /// `@derive(Copy)`: reading the place yields an independent copy.
    pub copy: bool,
    /// Identity of an instance whose type has `impl Drop` (0 = no destructor). See `heap.rs`.
    pub uid: u32,
}

#[derive(Clone, Debug)]
pub enum Payload {
    Unit,
    Tuple(Vec<Value>),
    Struct(Vec<(Rc<str>, Value)>),
}

#[derive(Clone, Debug)]
pub struct EnumVal {
    pub ty: Name,
    pub variant: Name,
    pub idx: u32,
    pub payload: Payload,
}

impl EnumVal {
    /// The variant name and payload of a value of the standard library's enum `ty`. A builtin's identity is its static
    /// name, so a program's own enum of that name is `None`, like any other type.
    pub fn std_variant(&self, ty: &str) -> Option<(&str, &Payload)> {
        (self.ty.is_builtin() && &*self.ty == ty).then_some((&*self.variant, &self.payload))
    }
}

/// A type or variant name: the standard library's are static (building an `Option` allocates no
/// name), a program's are interned in its definitions (`EnumDef`).
#[derive(Clone, Debug)]
pub enum Name {
    Static(&'static str),
    Shared(Rc<str>),
}

impl Name {
    /// True for a name the standard library built (`Name::Static`); a program's own types carry `Name::Shared`.
    /// Builtin behavior keyed on a type name must check this first, so a program's `enum HttpError` is its own type.
    #[inline]
    pub fn is_builtin(&self) -> bool {
        matches!(self, Name::Static(_))
    }
}

impl std::ops::Deref for Name {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        match self {
            Name::Static(s) => s,
            Name::Shared(s) => s,
        }
    }
}

impl PartialEq for Name {
    fn eq(&self, o: &Name) -> bool {
        **self == **o
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl From<&str> for Name {
    fn from(s: &str) -> Name {
        Name::Shared(Rc::from(s))
    }
}

impl From<Rc<str>> for Name {
    fn from(s: Rc<str>) -> Name {
        Name::Shared(s)
    }
}

pub use super::kmap::KMap;

/// Total-ordered map key wrapper.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, o: &Key) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Key {
    #[inline]
    fn cmp(&self, o: &Key) -> Ordering {
        // integer keys (the common case) inline: `structural_cmp`'s order for them
        if let (Value::Int(a, ta), Value::Int(b, tb)) = (&self.0, &o.0) {
            if *ta != IntTy::U128 && *tb != IntTy::U128 {
                return a.cmp(b);
            }
        }
        self.0.structural_cmp(&o.0)
    }
}

#[derive(Clone, Debug)]
pub enum Proj {
    Field(Rc<str>),
    Index(usize),
    Key(Value),
}

/// A location inside a variable slot: the target of a `&mut` borrow.
#[derive(Clone, Debug)]
pub struct Place {
    pub slot: Slot,
    pub path: Vec<Proj>,
    /// Set for lock/borrow guards: keeps the lock held while any copy of the guard lives.
    pub guard: Option<Rc<super::locks::GuardToken>>,
}


pub enum Callable {
    Closure {
        params: &'static [String],
        body: &'static Expression<'static>,
        env: Vec<(&'static str, Slot)>,
        module: usize,
        self_ty: Option<Rc<str>>,
        tparams: Vec<(Rc<str>, Option<Type>)>,
        /// The trait whose default method created the closure: `self.m()` in it names that trait's `m`.
        bound_trait: Option<Rc<str>>,
    },
    /// A user function addressed by (module, qualified name), e.g. `Type::method`.
    Named { module: usize, name: Rc<str> },
    /// A builtin function or enum-variant constructor addressed by path, e.g. `Some`.
    Path(Rc<str>),
    /// A call with evaluated arguments, run later (the body of a `spawn f(x)` task).
    Thunk { func: Value, args: Vec<Value> },
    /// The future of a not-yet-run `async fn` call: arguments are evaluated, the body runs on `.await`.
    Deferred { func: Rc<crate::interpreter::engine::FuncDef>, args: Vec<Value>, self_val: Option<Value>, targs: Vec<Type>, expected: Option<Type> },
}

impl fmt::Debug for Callable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Callable::Closure { params, .. } => write!(f, "<closure |{}|>", params.join(", ")),
            Callable::Named { name, .. } => write!(f, "<fn {}>", name),
            Callable::Path(p) => write!(f, "<fn {}>", p),
            Callable::Deferred { func, .. } => write!(f, "<future {}>", func.qual),
            Callable::Thunk { .. } => write!(f, "<task body>"),
        }
    }
}

impl fmt::Debug for IterState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<iter>")
    }
}

/// The interior-mutability wrappers (`Rc`/`Arc` are `Value::Rc`, not a cell).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    RefCell,
    Cell,
    Mutex,
    RwLock,
    Atomic,
}

impl CellKind {
    pub fn name(self) -> &'static str {
        match self {
            CellKind::RefCell => "RefCell",
            CellKind::Cell => "Cell",
            CellKind::Mutex => "Mutex",
            CellKind::RwLock => "RwLock",
            CellKind::Atomic => "Atomic",
        }
    }
}

/// `Value` stays 32 bytes (the size of an `i128` integer with its width): larger payloads (ranges,
/// places) are boxed, since every element of a `Vec` is a `Value`.
const _: () = assert!(std::mem::size_of::<Value>() <= 32);

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Bool(bool),
    Int(i128, IntTy),
    Float(f64, FloatTy),
    Char(char),
    Str(Rc<String>),
    Vec(Rc<super::vecbody::VecBody>),
    Tuple(Rc<Vec<Value>>),
    Struct(Rc<StructVal>),
    Enum(Rc<EnumVal>),
    Map(Rc<KMap>),
    Set(Rc<KMap>),
    /// Half-open integer range; `a..=b` is stored as `a..b+1`.
    Range(Box<(i128, i128)>, IntTy),
    Iter(Iter),
    Func(Rc<Callable>),
    /// `fmt::Formatter` / `String` sink used by `write!` inside `impl Display`.
    Formatter(Rc<RefCell<String>>),
    Ref(Box<Place>),
    /// `Rc<T>` / `Arc<T>`: a shared slot. Clones alias; strong counts are computed by reachability.
    Rc(Slot),
    /// `Weak<T>` of an `Rc` slot: a real `std::rc::Weak`, so a value kept alive only by an `Rc`
    /// cycle still upgrades (Rust leaks cycles).
    Weak(std::rc::Weak<RefCell<Value>>),
    /// `RefCell` / `Cell` / `Mutex` / `RwLock`: an interior-mutable slot.
    Cell(CellKind, Slot, Rc<super::locks::CellState>),
    /// Host objects: threads, channels, durations... (see `native.rs`).
    Native(Rc<dyn super::native::Native>),
}

impl Value {
    /// `clone` with the scalar cases inline: a scalar owns nothing, so copying it needs no call into the derived
    /// `Clone` (a jump table over every variant). Same result as `clone` for every value.
    #[inline(always)]
    pub fn dup(&self) -> Value {
        match self {
            Value::Int(a, t) => Value::Int(*a, *t),
            Value::Bool(b) => Value::Bool(*b),
            Value::Unit => Value::Unit,
            Value::Float(f, t) => Value::Float(*f, *t),
            Value::Char(c) => Value::Char(*c),
            other => other.clone(),
        }
    }

    /// Drop with the scalar cases inline: a scalar owns nothing, so it skips the drop-glue call.
    #[inline(always)]
    pub fn discard(self) {
        match self {
            Value::Int(..) | Value::Bool(_) | Value::Unit | Value::Float(..) | Value::Char(_) => std::mem::forget(self),
            other => drop(other),
        }
    }

    /// The half-open range `a..b` of width `t`.
    pub fn range(a: i128, b: i128, t: IntTy) -> Value {
        Value::Range(Box::new((a, b)), t)
    }
    pub fn int(v: i128) -> Value {
        Value::Int(v, IntTy::Lit)
    }
    pub fn typed(v: i128, t: IntTy) -> Value {
        Value::Int(v, t)
    }
    pub fn usize(v: usize) -> Value {
        Value::Int(v as i128, IntTy::Usize)
    }
    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(Rc::new(s.into()))
    }
    /// The elements of a `Vec` or a tuple (a packed `Vec` unpacks into its read cache).
    pub fn items(&self) -> &[Value] {
        match self {
            Value::Vec(b) => b,
            Value::Tuple(t) => t,
            _ => &[],
        }
    }
    pub fn vec(v: Vec<Value>) -> Value {
        Value::Vec(Rc::new(v.into()))
    }
    pub fn tuple(v: Vec<Value>) -> Value {
        if v.is_empty() {
            Value::Unit
        } else {
            Value::Tuple(Rc::new(v))
        }
    }
    pub fn btree_map(m: BTreeMap<Key, Value>) -> Value {
        Value::Map(Rc::new(KMap::from(m)))
    }
    pub fn hash_map(m: BTreeMap<Key, Value>) -> Value {
        Value::Map(Rc::new(KMap::hash_map(m)))
    }
    pub fn btree_set(m: BTreeMap<Key, Value>) -> Value {
        Value::Set(Rc::new(KMap::from(m)))
    }
    pub fn hash_set(m: BTreeMap<Key, Value>) -> Value {
        Value::Set(Rc::new(KMap::hash_map(m)))
    }
    pub fn float(f: f64) -> Value {
        Value::Float(f, FloatTy::F64)
    }

    pub fn enum_val(ty: &str, variant: &str, idx: u32, payload: Payload) -> Value {
        Value::Enum(Rc::new(EnumVal {
            ty: ty.into(),
            variant: variant.into(),
            idx,
            payload,
        }))
    }
    /// A standard-library enum value (static names: no allocation for them).
    pub fn std_enum(ty: &'static str, variant: &'static str, idx: u32, payload: Payload) -> Value {
        Value::Enum(Rc::new(EnumVal { ty: Name::Static(ty), variant: Name::Static(variant), idx, payload }))
    }
    /// A standard-library struct value.
    pub fn std_struct(name: &str, fields: Vec<(&str, Value)>) -> Value {
        Value::Struct(Rc::new(StructVal {
            name: Rc::from(name),
            fields: fields.into_iter().map(|(n, v)| (Rc::from(n), v)).collect(),
            copy: false,
            uid: 0,
        }))
    }
    /// [`EnumVal::std_variant`] of an enum value; `None` for any other kind.
    pub fn std_variant(&self, ty: &str) -> Option<(&str, &Payload)> {
        match self {
            Value::Enum(e) => e.std_variant(ty),
            _ => None,
        }
    }
    /// Field `name` of a struct value.
    pub fn struct_field(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Struct(sv) => sv.fields.iter().find(|(n, _)| &**n == name).map(|(_, x)| x),
            _ => None,
        }
    }
    pub fn some(v: Value) -> Value {
        Value::std_enum("Option", "Some", 1, Payload::Tuple(vec![v]))
    }
    pub fn none() -> Value {
        Value::std_enum("Option", "None", 0, Payload::Unit)
    }
    pub fn ok(v: Value) -> Value {
        Value::std_enum("Result", "Ok", 0, Payload::Tuple(vec![v]))
    }
    pub fn err(v: Value) -> Value {
        Value::std_enum("Result", "Err", 1, Payload::Tuple(vec![v]))
    }
    pub fn option(v: Option<Value>) -> Value {
        match v {
            Some(v) => Value::some(v),
            None => Value::none(),
        }
    }

    /// Option/Result payload views.
    pub fn as_option(&self) -> Option<Option<&Value>> {
        match self {
            Value::Enum(e) if &*e.ty == "Option" => match &e.payload {
                Payload::Tuple(v) if e.idx == 1 => Some(v.first()),
                _ => Some(None),
            },
            _ => None,
        }
    }

    pub fn is_copy_aggregate(&self) -> bool {
        match self {
            Value::Struct(s) => s.copy,
            Value::Tuple(_) => true,
            _ => false,
        }
    }

    pub fn type_name(&self) -> String {
        match self {
            Value::Unit => "()".into(),
            Value::Bool(_) => "bool".into(),
            Value::Int(_, t) => t.name().into(),
            Value::Float(_, FloatTy::F32) => "f32".into(),
            Value::Float(..) => "f64".into(),
            Value::Char(_) => "char".into(),
            Value::Str(_) => "String".into(),
            Value::Vec(_) => "Vec".into(),
            Value::Tuple(_) => "tuple".into(),
            Value::Struct(s) => s.name.to_string(),
            Value::Enum(e) => e.ty.to_string(),
            Value::Map(_) => "HashMap".into(),
            Value::Set(_) => "HashSet".into(),
            Value::Range(..) => "Range".into(),
            Value::Iter(_) => "Iterator".into(),
            Value::Func(_) => "fn".into(),
            Value::Formatter(_) => "Formatter".into(),
            Value::Ref(_) => "&mut".into(),
            Value::Rc(_) => "Rc".into(),
            Value::Weak(_) => "Weak".into(),
            Value::Cell(k, ..) => k.name().into(),
            Value::Native(n) => n.type_name().into(),
        }
    }

    /// Total structural ordering (used for ==, <, sort, BTreeMap keys).
    pub fn structural_cmp(&self, other: &Value) -> Ordering {
        use Value::*;
        match (self, other) {
            (Unit, Unit) => Ordering::Equal,
            (Bool(a), Bool(b)) => a.cmp(b),
            (Int(a, IntTy::U128), Int(b, _)) | (Int(a, _), Int(b, IntTy::U128)) => (*a as u128).cmp(&(*b as u128)),
            (Int(a, _), Int(b, _)) => a.cmp(b),
            (Float(a, _), Float(b, _)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Int(a, _), Float(b, _)) => (*a as f64).partial_cmp(b).unwrap_or(Ordering::Equal),
            (Float(a, _), Int(b, _)) => a.partial_cmp(&(*b as f64)).unwrap_or(Ordering::Equal),
            (Char(a), Char(b)) => a.cmp(b),
            (Str(a), Str(b)) => a.as_str().cmp(b.as_str()),
            (Vec(a), Vec(b)) => cmp_seq(a, b),
            (Tuple(a), Tuple(b)) => cmp_seq(a, b),
            (Struct(a), Struct(b)) => {
                for ((_, x), (_, y)) in a.fields.iter().zip(b.fields.iter()) {
                    let o = x.structural_cmp(y);
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                Ordering::Equal
            }
            (Enum(a), Enum(b)) => a.idx.cmp(&b.idx).then_with(|| match (&a.payload, &b.payload) {
                (Payload::Tuple(x), Payload::Tuple(y)) => cmp_seq(x, y),
                (Payload::Struct(x), Payload::Struct(y)) => {
                    for ((_, p), (_, q)) in x.iter().zip(y.iter()) {
                        let o = p.structural_cmp(q);
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                    Ordering::Equal
                }
                _ => Ordering::Equal,
            }),
            (Map(a), Map(b)) | (Set(a), Set(b)) => {
                let ka: std::vec::Vec<_> = a.iter().collect();
                let kb: std::vec::Vec<_> = b.iter().collect();
                for ((k1, v1), (k2, v2)) in ka.iter().zip(kb.iter()) {
                    let o = k1.cmp(k2).then_with(|| v1.structural_cmp(v2));
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                ka.len().cmp(&kb.len())
            }
            (Range(x, _), Range(y, _)) => x.cmp(y),
            (Rc(a), Rc(b)) => a.borrow().structural_cmp(&b.borrow()),
            (Cell(_, a, _), Cell(_, b, _)) => a.borrow().structural_cmp(&b.borrow()),
            (Native(a), Native(b)) => match (a.order_key(), b.order_key()) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => (std::rc::Rc::as_ptr(a) as *const () as usize).cmp(&(std::rc::Rc::as_ptr(b) as *const () as usize)),
            },
            (Rc(p), o) => p.borrow().structural_cmp(o),
            (s, Rc(p)) => s.structural_cmp(&p.borrow()),
            (Ref(p), o) => p.slot.borrow().structural_cmp(o),
            (s, Ref(p)) => s.structural_cmp(&p.slot.borrow()),
            _ => self.rank().cmp(&other.rank()),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Value::Unit => 0,
            Value::Bool(_) => 1,
            Value::Int(..) => 2,
            Value::Float(..) => 3,
            Value::Char(_) => 4,
            Value::Str(_) => 5,
            _ => 6,
        }
    }

    pub fn structural_eq(&self, other: &Value) -> bool {
        // NaN != NaN like Rust
        if let (Value::Float(a, _), Value::Float(b, _)) = (self, other) {
            return a == b;
        }
        // runtime `impl PartialEq<&str> for HttpMethod` (case-insensitive)
        if let (Value::Enum(e), Value::Str(s)) | (Value::Str(s), Value::Enum(e)) = (self, other) {
            if &*e.ty == "HttpMethod" {
                return e.variant.eq_ignore_ascii_case(s);
            }
        }
        self.structural_cmp(other) == Ordering::Equal
    }
}

fn cmp_seq(a: &[Value], b: &[Value]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let o = x.structural_cmp(y);
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// `Type` helpers shared by evaluator and builtins.
pub fn type_is_float(t: &Type) -> Option<FloatTy> {
    match t {
        Type::Float => Some(FloatTy::F64),
        Type::Custom(n) if n == "f64" => Some(FloatTy::F64),
        Type::Custom(n) if n == "f32" => Some(FloatTy::F32),
        Type::Reference(i) | Type::MutableReference(i) => type_is_float(i),
        _ => None,
    }
}
