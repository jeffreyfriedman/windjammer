//! The static type of a value, in Windjammer's terms: what the value is, never how an output language spells it.
//! A borrow is not a type (`&T` reads as `T`; whether a use shares or moves the value is a fact of that use), text is
//! one type, and a number carries its exact width. What no declaration fixes is [`ValueType::Opaque`] with a reason.

use crate::parser::Type;

/// The width of an integer: a fixed number of bits, or the platform's index width (ADR-0028).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Width {
    Bits(u8),
    Index,
}

/// The core types with a declared surface that have no form of their own in the language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Core {
    Deque,
    Map,
    SortedMap,
    Set,
    SortedSet,
    /// Values produced one at a time (what `iter()`, `map` and `filter` return).
    Sequence,
    Task,
    ThreadHandle,
    Sender,
    Receiver,
    Duration,
    Instant,
    Ordering,
}

/// Each core type with the name its surface is declared under (`std/rust_core.wji`), then other names it goes by.
const CORE_NAMES: [(Core, &str); 14] = [
    (Core::Deque, "VecDeque"),
    (Core::Map, "HashMap"),
    (Core::SortedMap, "BTreeMap"),
    (Core::Set, "HashSet"),
    (Core::SortedSet, "BTreeSet"),
    (Core::Sequence, "Iterator"),
    (Core::Task, "Task"),
    (Core::ThreadHandle, "JoinHandle"),
    (Core::Sender, "Sender"),
    (Core::Receiver, "Receiver"),
    (Core::Duration, "Duration"),
    (Core::Instant, "Instant"),
    (Core::Ordering, "Ordering"),
    (Core::Map, "Map"),
];

/// The names of a list beside its own form in the parser (`Type::Vec`).
const LIST_NAMES: [&str; 2] = ["Vec", "List"];

/// The names of text beside its own form in the parser (`Type::String`): all one type.
const TEXT_NAMES: [&str; 3] = ["string", "String", "str"];

/// Types that only an output language has.
const BACKEND_TYPES: [&str; 9] = [
    "Rc", "Arc", "Box", "Cell", "RefCell", "Mutex", "RwLock", "Cow", "Weak",
];

/// Why an expression has no static type yet. The ratchet counts them by reason, so each later part of the typed IR
/// takes out its own line (std module functions in part 2; closures, generics and trait methods in part 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Why {
    /// A function, type or constant of a std module (`strings.trim(s)`).
    StdModule,
    /// A type that only an output language has (`Rc<T>`): the IR records meaning and has no name for it.
    BackendType,
    /// A trait used as a type, or a method found only through a type parameter's trait.
    Trait,
    /// A closure's parameter or result that its context does not fix.
    Closure,
    /// A type parameter that no argument, annotation or use fixes (`None`, `[]`).
    Unfixed,
    /// A name, field or method that no visible declaration has.
    Undeclared,
    /// Two operands, or two branches, of different types.
    Mismatch,
    /// A form the typer has no rule for.
    NoRule,
}

impl Why {
    pub fn id(self) -> &'static str {
        match self {
            Why::StdModule => "std-module",
            Why::BackendType => "backend-type",
            Why::Trait => "trait",
            Why::Closure => "closure",
            Why::Unfixed => "unfixed",
            Why::Undeclared => "undeclared",
            Why::Mismatch => "mismatch",
            Why::NoRule => "no-rule",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ValueType {
    Unit,
    /// The expression does not finish (`return x`, `panic("..")`).
    Never,
    Bool,
    Char,
    Text,
    Int {
        signed: bool,
        width: Width,
    },
    Float {
        bits: u8,
    },
    List(Box<ValueType>),
    FixedList(Box<ValueType>, usize),
    Optional(Box<ValueType>),
    Outcome(Box<ValueType>, Box<ValueType>),
    Range(Box<ValueType>),
    Tuple(Vec<ValueType>),
    Function {
        params: Vec<ValueType>,
        result: Box<ValueType>,
    },
    Core(Core, Vec<ValueType>),
    /// A type the program declares, with its type arguments.
    User(String, Vec<ValueType>),
    /// A type parameter of the enclosing declaration.
    Param(String),
    /// The name of a module or a type in front of `::` or `.`: a path, which has no value.
    Name,
    Opaque(Why),
}

pub(super) const fn opaque(why: Why) -> ValueType {
    ValueType::Opaque(why)
}

/// What a name in a declared type stands for: `Some` for a type parameter, an alias, `Self` or a declared type.
pub type Resolve<'a> = dyn Fn(&str, Vec<ValueType>) -> Option<ValueType> + 'a;

impl ValueType {
    pub const INT: ValueType = ValueType::Int {
        signed: true,
        width: Width::Bits(64),
    };
    pub const INDEX: ValueType = ValueType::Int {
        signed: false,
        width: Width::Index,
    };
    pub const FLOAT: ValueType = ValueType::Float { bits: 64 };

    /// The number type a name spells (`int`, `u8`, `usize`, `f32`).
    pub fn number(name: &str) -> Option<ValueType> {
        let int = |signed, width| Some(ValueType::Int { signed, width });
        match name {
            "int" => Some(Self::INT),
            "uint" => int(false, Width::Bits(64)),
            "usize" => Some(Self::INDEX),
            "isize" => int(true, Width::Index),
            "float" => Some(Self::FLOAT),
            _ => {
                let bits: u8 = name.get(1..)?.parse().ok()?;
                match (name.get(..1)?, bits) {
                    ("i", 8 | 16 | 32 | 64 | 128) => int(true, Width::Bits(bits)),
                    ("u", 8 | 16 | 32 | 64 | 128) => int(false, Width::Bits(bits)),
                    ("f", 32 | 64) => Some(ValueType::Float { bits }),
                    _ => None,
                }
            }
        }
    }

    /// The value type a declaration spells. `resolve` answers for the program's own names before the core types'.
    pub fn declared(t: &Type, resolve: &Resolve) -> ValueType {
        let of = |t: &Type| Box::new(Self::declared(t, resolve));
        let all = |ts: &[Type]| {
            ts.iter()
                .map(|t| Self::declared(t, resolve))
                .collect::<Vec<_>>()
        };
        let function = |params: &[Type], result: &Option<Box<Type>>| ValueType::Function {
            params: all(params),
            result: result.as_ref().map_or(Box::new(ValueType::Unit), |r| of(r)),
        };
        match t {
            Type::Int => Self::INT,
            Type::Int32 => ValueType::Int {
                signed: true,
                width: Width::Bits(32),
            },
            Type::Uint => ValueType::Int {
                signed: false,
                width: Width::Bits(64),
            },
            Type::Float => Self::FLOAT,
            Type::Bool => ValueType::Bool,
            Type::String => ValueType::Text,
            Type::Reference(t) | Type::MutableReference(t) => Self::declared(t, resolve),
            Type::Option(t) => ValueType::Optional(of(t)),
            Type::Result(t, e) => ValueType::Outcome(of(t), of(e)),
            Type::Vec(t) => ValueType::List(of(t)),
            Type::Array(t, 0) => ValueType::List(of(t)),
            Type::Array(t, n) => ValueType::FixedList(of(t), *n),
            Type::Tuple(ts) if ts.is_empty() => ValueType::Unit,
            Type::Tuple(ts) => ValueType::Tuple(all(ts)),
            Type::FunctionPointer {
                params,
                return_type,
            } => function(params, return_type),
            Type::ClosureTrait {
                params,
                return_type,
                ..
            } => function(params, return_type),
            Type::Custom(n) | Type::Generic(n) => Self::named(n, Vec::new(), resolve),
            Type::Parameterized(n, args) => Self::named(n, all(args), resolve),
            Type::Associated(base, name) => resolve(&format!("{base}::{name}"), Vec::new())
                .unwrap_or(ValueType::Opaque(Why::Trait)),
            Type::TraitObject(_) | Type::ImplTrait(_) => ValueType::Opaque(Why::Trait),
            Type::RawPointer { .. } => ValueType::Opaque(Why::BackendType),
            Type::Infer => ValueType::Opaque(Why::Unfixed),
        }
    }

    fn named(name: &str, mut args: Vec<ValueType>, resolve: &Resolve) -> ValueType {
        if let Some(t) = resolve(name, args.clone()) {
            return t;
        }
        let leaf = crate::type_classification::type_name_leaf(name);
        if let Some((core, _)) = CORE_NAMES.iter().find(|(_, n)| *n == leaf) {
            return ValueType::Core(*core, args);
        }
        if LIST_NAMES.contains(&leaf) {
            args.resize(1, ValueType::Opaque(Why::Unfixed));
            return ValueType::List(Box::new(args.remove(0)));
        }
        if TEXT_NAMES.contains(&leaf) {
            return ValueType::Text;
        }
        if BACKEND_TYPES.contains(&leaf) {
            return ValueType::Opaque(Why::BackendType);
        }
        match leaf {
            "bool" => ValueType::Bool,
            "char" => ValueType::Char,
            "()" => ValueType::Unit,
            _ => Self::number(leaf).unwrap_or(ValueType::Opaque(Why::Undeclared)),
        }
    }

    /// The surface that declares this type's methods, with the arguments of the surface's own type parameters.
    pub fn surface(&self) -> Option<(&'static str, Vec<ValueType>)> {
        Some(match self {
            ValueType::List(t) | ValueType::FixedList(t, _) => ("Vec", vec![(**t).clone()]),
            ValueType::Range(t) => ("Iterator", vec![(**t).clone()]),
            ValueType::Optional(t) => ("Option", vec![(**t).clone()]),
            ValueType::Outcome(t, e) => ("Result", vec![(**t).clone(), (**e).clone()]),
            ValueType::Text => ("String", Vec::new()),
            ValueType::Char => ("Char", Vec::new()),
            ValueType::Int { .. } => ("Integer", vec![self.clone()]),
            ValueType::Float { .. } => ("Float", vec![self.clone()]),
            ValueType::Core(c, args) => (CORE_NAMES.iter().find(|(k, _)| k == c)?.1, args.clone()),
            _ => return None,
        })
    }

    /// The type of the values a `for` loop over this one yields.
    pub fn element(&self) -> ValueType {
        match self {
            ValueType::List(t)
            | ValueType::FixedList(t, _)
            | ValueType::Range(t)
            | ValueType::Optional(t) => (**t).clone(),
            ValueType::Core(Core::Map | Core::SortedMap, args) if args.len() == 2 => {
                ValueType::Tuple(args.clone())
            }
            ValueType::Core(Core::Deque | Core::Set | Core::SortedSet | Core::Sequence, args)
                if args.len() == 1 =>
            {
                args[0].clone()
            }
            ValueType::Opaque(why) => ValueType::Opaque(*why),
            _ => ValueType::Opaque(Why::NoRule),
        }
    }

    pub fn is_number(&self) -> bool {
        matches!(self, ValueType::Int { .. } | ValueType::Float { .. })
    }

    /// A value whose copy is the value itself: reading it never moves it.
    pub fn is_plain(&self) -> bool {
        match self {
            ValueType::Unit
            | ValueType::Never
            | ValueType::Bool
            | ValueType::Char
            | ValueType::Int { .. }
            | ValueType::Float { .. } => true,
            ValueType::Tuple(ts) => ts.iter().all(ValueType::is_plain),
            ValueType::Optional(t) | ValueType::FixedList(t, _) => t.is_plain(),
            _ => false,
        }
    }

    /// The parts of a compound type, in declaration order.
    pub(super) fn parts(&self) -> Vec<&ValueType> {
        match self {
            ValueType::List(t)
            | ValueType::FixedList(t, _)
            | ValueType::Optional(t)
            | ValueType::Range(t) => vec![t],
            ValueType::Outcome(a, b) => vec![a, b],
            ValueType::Tuple(ts) | ValueType::Core(_, ts) | ValueType::User(_, ts) => {
                ts.iter().collect()
            }
            ValueType::Function { params, result } => params.iter().chain([&**result]).collect(),
            _ => Vec::new(),
        }
    }

    /// The same type with each part replaced by `f(part)`.
    pub fn map_parts(&self, f: &mut dyn FnMut(&ValueType) -> ValueType) -> ValueType {
        match self {
            ValueType::List(t) => ValueType::List(Box::new(f(t))),
            ValueType::FixedList(t, n) => ValueType::FixedList(Box::new(f(t)), *n),
            ValueType::Optional(t) => ValueType::Optional(Box::new(f(t))),
            ValueType::Range(t) => ValueType::Range(Box::new(f(t))),
            ValueType::Outcome(a, b) => ValueType::Outcome(Box::new(f(a)), Box::new(f(b))),
            ValueType::Tuple(ts) => ValueType::Tuple(ts.iter().map(f).collect()),
            ValueType::Core(c, ts) => ValueType::Core(*c, ts.iter().map(f).collect()),
            ValueType::User(n, ts) => ValueType::User(n.clone(), ts.iter().map(f).collect()),
            ValueType::Function { params, result } => {
                let params = params.iter().map(&mut *f).collect();
                ValueType::Function {
                    params,
                    result: Box::new(f(result)),
                }
            }
            leaf => leaf.clone(),
        }
    }

    /// Why this type is not fully known: the reason of its first opaque part.
    pub fn opaque(&self) -> Option<Why> {
        match self {
            ValueType::Opaque(why) => Some(*why),
            _ => self.parts().into_iter().find_map(ValueType::opaque),
        }
    }

    /// Whether two types have the same outer shape, so their parts correspond.
    pub(super) fn same_shape(&self, other: &ValueType) -> bool {
        let head = |t: &ValueType| t.map_parts(&mut |_| ValueType::Unit);
        head(self) == head(other)
    }

    /// `self` with its opaque parts filled from `other`; `None` when the two disagree on a known part.
    pub fn merge(&self, other: &ValueType) -> Option<ValueType> {
        match (self, other) {
            (ValueType::Opaque(_) | ValueType::Never, t) => Some(t.clone()),
            (t, ValueType::Opaque(_) | ValueType::Never) => Some(t.clone()),
            // A list literal is a list or a fixed list, as its context says.
            (ValueType::FixedList(a, n), ValueType::FixedList(b, m)) if n == m => {
                Some(ValueType::FixedList(Box::new(a.merge(b)?), *n))
            }
            (ValueType::FixedList(a, n), ValueType::List(b))
            | (ValueType::List(b), ValueType::FixedList(a, n)) => {
                Some(ValueType::FixedList(Box::new(a.merge(b)?), *n))
            }
            _ if self.same_shape(other) => {
                let theirs = other.parts();
                let mut next = theirs.into_iter();
                let mut whole = true;
                let merged = self.map_parts(&mut |a| {
                    let both = next.next().and_then(|b| a.merge(b));
                    whole &= both.is_some();
                    both.unwrap_or(ValueType::Opaque(Why::Mismatch))
                });
                whole.then_some(merged)
            }
            _ => None,
        }
    }
}

/// The constructors of an option and an outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapper {
    Some,
    Ok,
    Err,
}

const WRAPPERS: [(Wrapper, [&str; 2]); 3] = [
    (Wrapper::Some, ["Some", "Option::Some"]),
    (Wrapper::Ok, ["Ok", "Result::Ok"]),
    (Wrapper::Err, ["Err", "Result::Err"]),
];

impl Wrapper {
    pub fn named(path: &str) -> Option<Wrapper> {
        WRAPPERS
            .iter()
            .find(|(_, names)| names.contains(&path))
            .map(|(w, _)| *w)
    }

    /// The type of what it holds in a value of type `whole`.
    pub fn payload(self, whole: &ValueType) -> Option<&ValueType> {
        match (self, whole) {
            (Wrapper::Some, ValueType::Optional(t))
            | (Wrapper::Ok, ValueType::Outcome(t, _))
            | (Wrapper::Err, ValueType::Outcome(_, t)) => Some(t),
            _ => None,
        }
    }
}
