//! Centralized type classification for the Windjammer compiler.
//!
//! This module is the **single source of truth** for classifying type names,
//! trait names, constructor names, and container types. ALL code that needs
//! to know about type categories MUST query this module instead of scattering
//! hardcoded `matches!("i8" | "i16" | ...)` across the codebase.
//!
//! For method-level classification, see `method_registry`.

// =============================================================================
// Primitive Type Classification
// =============================================================================

/// Integer types recognized by the Windjammer compiler.
pub fn is_integer_type(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
    )
}

/// Float types recognized by the Windjammer compiler.
pub fn is_float_type(name: &str) -> bool {
    matches!(name, "f32" | "f64")
}

/// All numeric types (integer + float).
pub fn is_numeric_type(name: &str) -> bool {
    is_integer_type(name) || is_float_type(name)
}

/// Primitive types that implement `Copy` (numeric + bool + char).
pub fn is_copy_primitive(name: &str) -> bool {
    is_numeric_type(name) || matches!(name, "bool" | "char")
}

/// `f32::MAX` / `i32::MIN` / `bool::default`-style Identifier paths.
///
/// The parser folds `Type::ASSOC` into a single Identifier. Any associated
/// path whose first segment is a Copy primitive has that primitive type —
/// no MAX/MIN name list.
pub fn copy_primitive_associated_path_type(name: &str) -> Option<&str> {
    let (prefix, rest) = name.split_once("::")?;
    if rest.is_empty() || !is_copy_primitive(prefix) {
        return None;
    }
    Some(prefix)
}

/// Copy formals that stay pass-by-value in generated Rust signatures.
///
/// Scalars and references pass by value; Copy **aggregates** (structs/enums registered
/// as Copy) borrow as `&T` when read-only so call sites avoid redundant copies.
pub fn is_copy_pass_by_value_formal(ty: &crate::parser::ast::types::Type) -> bool {
    use crate::parser::ast::types::Type;
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
        Type::Reference(_) => true,
        Type::RawPointer { .. } | Type::FunctionPointer { .. } => true,
        Type::Custom(name) => is_copy_primitive(name) || name == "int",
        Type::Tuple(types) => types.iter().all(is_copy_pass_by_value_formal),
        _ => false,
    }
}

/// Valid numeric literal suffixes in the lexer.
pub fn is_numeric_suffix(name: &str) -> bool {
    matches!(
        name,
        "u128" | "i128" | "u64" | "i64" | "u32" | "i32" | "u16" | "i16" | "u8" | "i8" | "usize" | "isize"
    )
}

/// Types that never need `use` imports (prelude, primitives, or synthesized).
pub fn is_prelude_or_primitive(name: &str) -> bool {
    is_copy_primitive(name) || matches!(name, "str" | "string" | "String" | "Self" | "self" | "()")
}

// =============================================================================
// Copy Type Classification (Structural)
// =============================================================================

/// Well-known Copy aggregate names from engine/game metadata (Vec3, AABB, etc.).
/// Used when dependency `copy_structs` metadata has not been merged yet.
pub fn is_known_copy_aggregate(name: &str) -> bool {
    let base = name.rsplit("::").next().unwrap_or(name);
    matches!(
        base,
        "Vec2"
            | "Vec3"
            | "Vec4"
            | "Mat2"
            | "Mat3"
            | "Mat4"
            | "Quat"
            | "AABB"
            | "Rect"
            | "Point"
            | "Color"
            | "Colour"
            | "Vec2i"
            | "Vec3i"
            | "Vec4i"
            | "Vec2f"
            | "Vec3f"
            | "Vec4f"
            | "Vec3Save"
            | "Vec2Save"
            | "Transform2D"
            | "Bounds"
            | "Size"
            | "Extent"
    )
}

/// Determine if a `Type` tree is Copy given sets of known Copy structs/enums.
/// This is the canonical implementation used by both single-file and library
/// compilation for registry-building passes.
pub fn is_type_copy_with_registries(
    ty: &crate::parser::ast::types::Type,
    copy_structs: &std::collections::HashSet<String>,
    copy_enums: &std::collections::HashSet<String>,
) -> bool {
    use crate::parser::ast::types::Type;
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
        Type::Reference(_) => true,
        Type::MutableReference(_) => false,
        Type::Tuple(types) => types
            .iter()
            .all(|t| is_type_copy_with_registries(t, copy_structs, copy_enums)),
        Type::Option(inner) => is_type_copy_with_registries(inner, copy_structs, copy_enums),
        Type::Result(ok, err) => {
            is_type_copy_with_registries(ok, copy_structs, copy_enums)
                && is_type_copy_with_registries(err, copy_structs, copy_enums)
        }
        Type::Array(inner, _) => is_type_copy_with_registries(inner, copy_structs, copy_enums),
        Type::Vec(_) | Type::String => false,
        Type::RawPointer { pointee, .. } => {
            is_type_copy_with_registries(pointee.as_ref(), copy_structs, copy_enums)
        }
        Type::FunctionPointer { .. } => true,
        Type::Custom(name) => {
            copy_structs.contains(name) || copy_enums.contains(name) || is_copy_primitive(name)
        }
        _ => false,
    }
}

// =============================================================================
// Container / Stdlib Type Classification
// =============================================================================

/// Standard library generic containers — types that don't need `use` imports
/// and whose inner type arguments should be recursed into.
pub fn is_stdlib_container(name: &str) -> bool {
    matches!(
        name,
        "Vec"
            | "Option"
            | "Result"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "Box"
            | "Arc"
            | "Rc"
            | "RefCell"
            | "Cell"
            | "Mutex"
            | "RwLock"
            | "Weak"
            | "Pin"
            | "PhantomData"
            | "NonNull"
            | "VecDeque"
            | "BinaryHeap"
            | "LinkedList"
            | "SmallVec"
            | "Cow"
            | "Iter"
            | "Slice"
            | "Signal"
    )
}

/// Registry / field-map type key for signature lookup.
///
/// `Vec<T>` → `Vec`, `&Foo` → `Foo`, `string` → `String`. Analyzer, IR, and
/// codegen must use this instead of each matching a subset of `Type` variants.
pub fn type_to_registry_base(ty: &crate::parser::ast::types::Type) -> Option<String> {
    use crate::parser::ast::types::Type;
    match ty {
        Type::Custom(name) if name == "string" => Some("String".into()),
        Type::Custom(name) | Type::Parameterized(name, _) => {
            let base = name.split('<').next().unwrap_or(name);
            Some(base.to_string())
        }
        Type::Reference(inner) | Type::MutableReference(inner) => type_to_registry_base(inner),
        Type::Vec(_) => Some("Vec".into()),
        Type::Option(_) => Some("Option".into()),
        Type::Result(_, _) => Some("Result".into()),
        Type::String => Some("String".into()),
        Type::Array(_, _) => Some("Array".into()),
        Type::Float => Some("f32".into()),
        Type::Int | Type::Int32 => Some("i32".into()),
        Type::Uint => Some("usize".into()),
        Type::Bool => Some("bool".into()),
        _ => None,
    }
}

/// Returns true if the given `Type` is a stdlib container or wrapper.
/// Used by mutation detection to decide whether known-mutating heuristics
/// (like `push`, `insert`, `clear`) should apply even when a qualified
/// registry lookup missed.
pub fn is_stdlib_collection_or_wrapper(ty: &crate::parser::ast::types::Type) -> bool {
    use crate::parser::ast::types::Type;
    match ty {
        Type::Reference(inner) | Type::MutableReference(inner) => {
            is_stdlib_collection_or_wrapper(inner)
        }
        Type::Vec(_) | Type::Option(_) | Type::Result(_, _) | Type::String | Type::Array(_, _) => {
            true
        }
        Type::Parameterized(name, _) | Type::Custom(name) => {
            let base = name.split('<').next().unwrap_or(name);
            let short = base.rsplit("::").next().unwrap_or(base);
            is_stdlib_container(short)
        }
        _ => false,
    }
}

/// Large collection types (high heap allocation cost, never Copy).
pub fn is_large_collection(name: &str) -> bool {
    // Maps/sets (including IndexMap) — not Vec/medium collections.
    is_map_or_set_type_name(name)
}

/// Medium-sized collection types.
pub fn is_medium_collection(name: &str) -> bool {
    matches!(name, "Vec" | "VecDeque" | "LinkedList")
}

/// Map receiver leaf names (stdlib trait classification only — not ownership).
/// The std surface type whose methods are the iterator adapters (`map`, `filter`, ..): the one spelling of its name.
pub const ITERATOR_TYPE_NAME: &str = "Iterator";

pub const MAP_TYPE_NAMES: &[&str] = &[
    "HashMap",
    "BTreeMap",
    "IndexMap",
    "Map",
    "OrderedMap",
    "SlotMap",
    "ConcurrentMap",
];

/// Set receiver leaf names (stdlib trait classification only — not ownership).
pub const SET_TYPE_NAMES: &[&str] = &["HashSet", "BTreeSet", "Set"];

/// Containers whose generic `str` slots emit owned `String` in Rust
/// (`HashMap<str, str>` → `HashMap<String, String>`).
pub const OWNED_STR_SLOT_CONTAINER_NAMES: &[&str] = &[
    "HashMap",
    "BTreeMap",
    "BTreeSet",
    "HashSet",
    "Map",
    "OrderedMap",
    "SlotMap",
    "ConcurrentMap",
];

/// Leaf type name from a possibly qualified or generic type string.
pub fn type_name_leaf(name: &str) -> &str {
    let base = name.split('<').next().unwrap_or(name);
    base.rsplit("::").next().unwrap_or(base)
}

/// A path into Rust's own `std::sync::mpsc` (`mpsc::Sender<T>`, `std.sync.mpsc.Receiver<T>`): those ends are not the
/// ADR-0004 channel ends of the core surface (their `send` returns a `Result`).
pub fn is_rust_channel_path(name: &str) -> bool {
    name.starts_with("mpsc") || name.contains("mpsc::") || name.contains("mpsc.")
}

thread_local! {
    /// Type names the unit being compiled declares itself. A unit's own `struct Map` is not the std `Map`
    /// (whose `get` is lowered to `HashMap::get`), so its methods get no map handling.
    static UNIT_DECLARED_TYPES: std::cell::RefCell<std::collections::HashSet<String>> = std::cell::RefCell::new(std::collections::HashSet::new());
}

/// Restores the previous unit-declared type names when dropped; see [`declare_unit_types`].
pub struct UnitDeclaredTypesGuard(std::collections::HashSet<String>);

impl Drop for UnitDeclaredTypesGuard {
    fn drop(&mut self) {
        UNIT_DECLARED_TYPES.with(|d| *d.borrow_mut() = std::mem::take(&mut self.0));
    }
}

/// For the lifetime of the guard, `names` are the types the current unit declares (they are never map receivers).
pub fn declare_unit_types(names: std::collections::HashSet<String>) -> UnitDeclaredTypesGuard {
    UnitDeclaredTypesGuard(
        UNIT_DECLARED_TYPES.with(|d| std::mem::replace(&mut *d.borrow_mut(), names)),
    )
}

/// Is `name` (leaf of a path, generics ignored) a type the unit being compiled declares itself?
pub fn is_unit_declared_type(name: &str) -> bool {
    let base = name.split('<').next().unwrap_or(name);
    UNIT_DECLARED_TYPES.with(|d| d.borrow().contains(type_name_leaf(base)))
}

/// Map/associative container types (std names only: a type the unit declares itself is not one).
pub fn is_map_type(name: &str) -> bool {
    MAP_TYPE_NAMES.contains(&name) && !UNIT_DECLARED_TYPES.with(|d| d.borrow().contains(name))
}

/// Map/associative container type (handles generics and module paths).
pub fn is_map_type_name(name: &str) -> bool {
    is_map_type(type_name_leaf(name))
}

/// Set container type (handles generics and module paths).
pub fn is_set_type_name(name: &str) -> bool {
    SET_TYPE_NAMES.contains(&type_name_leaf(name))
}

/// Map or set container (handles generics and module paths).
pub fn is_map_or_set_type_name(name: &str) -> bool {
    is_map_type_name(name) || is_set_type_name(name)
}

/// Vec / VecDeque / LinkedList / map / set — stdlib collection receivers.
pub fn is_stdlib_collection_type_name(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    is_map_or_set_type_name(name) || is_medium_collection(leaf)
}

/// Collect turbofish targets (`Vec`, maps, sets).
pub fn is_collect_turbofish_target_base(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    leaf == "Vec" || is_map_or_set_type_name(name)
}

/// Generic containers that store `str` slots as owned `String` in Rust emit.
pub fn is_owned_str_slot_container(name: &str) -> bool {
    OWNED_STR_SLOT_CONTAINER_NAMES.contains(&type_name_leaf(name))
}

/// Stdlib types whose zero-arg empty constructor clears to `Default` (writeback take).
pub fn is_stdlib_default_empty_type(name: &str) -> bool {
    let short = type_name_leaf(name);
    is_map_type(short) || is_set_type_name(name) || matches!(short, "Vec" | "VecDeque" | "String")
}

/// Stdlib wrapper return/param bases (Vec, maps, sets, Option, Result) — not custom owned payloads.
///
/// Used when deciding whether a formal argument is *stored into* a user composite return
/// (`QuestId::new(id)` stores `id`) vs passed into a stdlib wrapper (`Vec::push`).
pub fn is_stdlib_wrapper_type_base(base: &str) -> bool {
    let leaf = type_name_leaf(base);
    is_map_type(leaf)
        || is_set_type_name(base)
        || matches!(leaf, "Vec" | "VecDeque" | "Option" | "Result")
}

/// `Vec` / `Vec<_>` container (AST `Type` form).
pub fn type_is_vec_container(ty: &crate::parser::ast::types::Type) -> bool {
    use crate::parser::ast::types::Type;
    match ty {
        Type::Vec(_) => true,
        Type::Parameterized(name, _) => type_name_leaf(name) == "Vec",
        Type::Custom(name) => {
            let leaf = type_name_leaf(name);
            leaf == "Vec" || name.starts_with("Vec<")
        }
        Type::Reference(inner) | Type::MutableReference(inner) => type_is_vec_container(inner),
        _ => false,
    }
}

/// Single-element iterable containers (`Vec`, sets, queues) — first type arg is the item.
pub fn is_single_elem_iterable_base(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    is_medium_collection(leaf)
        || is_set_type_name(name)
        || matches!(leaf, "BinaryHeap" | "IndexSet" | "SmallVec")
}

/// Receivers that store owned method args into a collection / string buffer.
pub fn is_collection_storage_receiver(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    is_stdlib_collection_type_name(name)
        || matches!(leaf, "BinaryHeap" | "IndexSet" | "String" | "string")
}

/// Stdlib bases safe for `std::mem::take` (implement `Default`).
/// A std type that is `Default` (empty) whatever its type arguments (`Vec<T>`, `HashMap<K, V>`, `Option<T>`);
/// `Box<T>` is `Default` only when `T` is.
pub fn is_default_for_any_elements(name: &str) -> bool {
    is_mem_take_stdlib_base(name) && type_name_leaf(name) != "Box"
}

pub fn is_mem_take_stdlib_base(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    is_stdlib_default_empty_type(name)
        || matches!(leaf, "Option" | "Box")
        || is_map_or_set_type_name(name)
}

// =============================================================================
// Drop / Lifetime Classification
// =============================================================================

/// The handle type `thread::spawn` returns.
pub const JOIN_HANDLE: &str = "JoinHandle";

/// Types with important `Drop` semantics (not safe to defer dropping).
pub fn has_significant_drop(name: &str) -> bool {
    matches!(
        name,
        "Mutex"
            | "RwLock"
            | "File"
            | "TcpStream"
            | "UdpSocket"
            | "Channel"
            | "Receiver"
            | "Sender"
            | "JoinHandle"
            | "MutexGuard"
            | "RwLockReadGuard"
            | "RwLockWriteGuard"
    )
}

/// Std / runtime-facing types that must not get combined `#[derive(Debug, Clone)]`
/// when used as a **field type leaf** (rustc E0277).
///
/// Important distinctions from `has_significant_drop`:
/// - `Sender` **is** `Clone` — do not list it here.
/// - `Mutex` / `RwLock` are **not** `Clone`, but `Arc<Mutex<T>>` **is** — callers must
///   special-case `Arc`/`Rc` wrappers so they do not treat the inner mutex as fatal.
///
/// Matches on the type leaf so `mpsc::Receiver<T>` and `Receiver<T>` are the same.
pub fn is_std_non_auto_debug_clone_type(name: &str) -> bool {
    let leaf = type_name_leaf(name);
    matches!(
        leaf,
        "Receiver"
            | "UnboundedReceiver"
            | "Mutex"
            | "RwLock"
            | "MutexGuard"
            | "RwLockReadGuard"
            | "RwLockWriteGuard"
            | "JoinHandle"
            | "File"
            | "TcpStream"
            | "UdpSocket"
            | "Child"
            | "Process"
            | "Channel"
            // Atomics: Debug yes, Clone no — skip auto Debug+Clone (same pattern as Receiver).
            | "AtomicBool"
            | "AtomicI32"
            | "AtomicI64"
            | "AtomicU32"
            | "AtomicU64"
            | "AtomicUsize"
            | "AtomicIsize"
    )
}

/// Shared-ownership wrappers that are always `Clone` (and `Debug` when the
/// payload is). Inner `Mutex`/`RwLock` / atomics must not block auto-derive.
pub fn is_shared_ownership_wrapper(name: &str) -> bool {
    matches!(type_name_leaf(name), "Arc" | "Rc" | "Weak")
}

/// Atomic sync primitives: `Debug` yes, bare `Clone` no — but `Arc<Atomic*>` is Clone.
pub fn is_atomic_sync_type(name: &str) -> bool {
    matches!(
        type_name_leaf(name),
        "AtomicBool"
            | "AtomicI32"
            | "AtomicI64"
            | "AtomicU32"
            | "AtomicU64"
            | "AtomicUsize"
            | "AtomicIsize"
    )
}

/// Language-level owned-text conversion methods (WJ `.string()` / Rust `.to_string()`).
///
/// These are syntax sugar for owned `String`, not ownership oracles for arbitrary APIs.
pub fn is_language_level_owned_string_convert(method: &str) -> bool {
    matches!(method, "string" | "to_string")
}

/// Explicit `.clone()` in WJ source is Rust leakage (lint W0005) — stripped at codegen.
///
/// Not an ownership oracle; only identifies the language-level clone sugar so call sites
/// share one predicate instead of scattering `method == "clone"`.
pub fn is_language_level_explicit_clone(method: &str) -> bool {
    method == "clone"
}

/// Macros that build an owned `String` from arguments (WJ interpolation → `format!`).
pub fn is_language_level_owned_string_macro(name: &str) -> bool {
    matches!(name, "format")
}

/// Language-level Option/Result constructors that wrap a payload (`None` has none).
pub fn is_option_result_payload_constructor(name: &str) -> bool {
    matches!(name, "Some" | "Ok" | "Err")
}

/// Option/Result constructors including unit `None`.
pub fn is_option_result_constructor(name: &str) -> bool {
    is_option_result_payload_constructor(name) || name == "None"
}

/// `Type::Variant` — PascalCase after `::` (enum variant, not `Type::new`).
pub fn is_enum_variant_constructor_path(qualified_name: &str) -> bool {
    qualified_name.rfind("::").is_some_and(|pos| {
        qualified_name[pos + 2..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
    })
}

/// Free-fn / `Type::Variant` call target that stores arguments as owned payload.
pub fn is_language_level_payload_call_name(name: &str) -> bool {
    is_option_result_payload_constructor(name)
        || is_enum_variant_constructor_path(name)
        || is_ownership_wrapper_constructor_path(name)
}

/// `Mutex::new` / `Arc::new` / `Box::new` ...: std wrappers own their payload (the argument is moved in).
pub fn is_ownership_wrapper_constructor_path(path: &str) -> bool {
    path.strip_suffix("::new").is_some_and(|ty| {
        matches!(ty.rsplit("::").next().unwrap_or(ty), "Mutex" | "RwLock" | "Arc" | "Rc" | "RefCell" | "Cell" | "Box" | "OnceCell")
    })
}

/// MethodCall name that stores arguments (`Some`/`Ok`/`Err` or PascalCase variant).
pub fn is_language_level_payload_method(method: &str) -> bool {
    is_option_result_payload_constructor(method)
        || method
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
}

// =============================================================================
// Trait Classification
// =============================================================================

/// Operator traits that consume `self` (owned receiver).
pub fn is_consuming_operator_trait(name: &str) -> bool {
    let base = name.rsplit("::").next().unwrap_or(name);
    matches!(
        base,
        "Add"
            | "Sub"
            | "Mul"
            | "Div"
            | "Rem"
            | "Neg"
            | "Not"
            | "BitAnd"
            | "BitOr"
            | "BitXor"
            | "Shl"
            | "Shr"
    )
}

/// Every `std::ops` operator trait: the consuming operators plus their compound-assignment forms.
/// A bound, supertrait or impl naming one needs `use std::ops::<Trait>;` in generated Rust.
pub fn is_std_ops_trait(name: &str) -> bool {
    let base = name.rsplit("::").next().unwrap_or(name);
    is_consuming_operator_trait(base)
        || base
            .strip_suffix("Assign")
            .is_some_and(is_consuming_operator_trait)
}

/// Conversion traits that consume `self` (owned receiver).
pub fn is_consuming_conversion_trait(name: &str) -> bool {
    let base = name.rsplit("::").next().unwrap_or(name);
    matches!(base, "Into" | "From" | "TryInto" | "TryFrom")
}

/// All traits where `self` should be owned (operators + conversions).
pub fn is_owned_self_trait(name: &str) -> bool {
    is_consuming_operator_trait(name) || is_consuming_conversion_trait(name)
}

/// Derive-style traits that use `&self` (borrowed receiver).
pub fn is_ref_receiver_trait(name: &str) -> bool {
    let base = name.rsplit("::").next().unwrap_or(name);
    matches!(
        base,
        "Display"
            | "Debug"
            | "Hash"
            | "PartialEq"
            | "Eq"
            | "PartialOrd"
            | "Ord"
            | "Clone"
            | "Copy"
            | "Default"
            | "Iterator"
            | "IntoIterator"
            | "AsRef"
            | "Deref"
    )
}

// =============================================================================
// Constructor / Factory Names
// =============================================================================

// Associated functions are return-type driven (`-> Self` / trait name) — do not
// hardcode factory names (`new` / `default` / …) for ownership or associated-fn detection.

// =============================================================================
// Method Classification
// =============================================================================

// Ownership-producing methods are signature-registry driven (`method_is_type_preserving_qualified`).

// =============================================================================
// Rust-to-Windjammer Type Mapping
// =============================================================================

/// Map a Rust type name to a Windjammer type name (for diagnostics).
pub fn rust_type_to_windjammer(rust_type: &str) -> &str {
    match rust_type {
        "i32" | "i64" | "isize" => "int",
        "u32" | "u64" | "usize" => "uint",
        "f32" | "f64" => "float",
        "&str" | "String" => "string",
        "bool" => "bool",
        "()" => "void",
        other => other,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_integer_types() {
        assert!(is_integer_type("i32"));
        assert!(is_integer_type("usize"));
        assert!(!is_integer_type("f32"));
        assert!(!is_integer_type("bool"));
        assert!(!is_integer_type("String"));
    }

    #[test]
    fn test_copy_primitives() {
        assert!(is_copy_primitive("i32"));
        assert!(is_copy_primitive("f64"));
        assert!(is_copy_primitive("bool"));
        assert!(is_copy_primitive("char"));
        assert!(!is_copy_primitive("String"));
        assert!(!is_copy_primitive("Vec"));
    }

    #[test]
    fn copy_primitive_associated_path_is_that_primitive() {
        assert_eq!(copy_primitive_associated_path_type("f32::MAX"), Some("f32"));
        assert_eq!(copy_primitive_associated_path_type("f32::MIN"), Some("f32"));
        assert_eq!(copy_primitive_associated_path_type("i32::MAX"), Some("i32"));
        assert_eq!(
            copy_primitive_associated_path_type("bool::default"),
            Some("bool")
        );
        assert_eq!(copy_primitive_associated_path_type("f32"), None);
        assert_eq!(copy_primitive_associated_path_type("String::new"), None);
        assert_eq!(copy_primitive_associated_path_type("Vec3::ZERO"), None);
    }

    #[test]
    fn test_stdlib_containers() {
        assert!(is_stdlib_container("Vec"));
        assert!(is_stdlib_container("HashMap"));
        assert!(is_stdlib_container("Option"));
        assert!(!is_stdlib_container("MyStruct"));
    }

    #[test]
    fn test_map_set_collection_helpers() {
        assert!(is_map_type_name("std::collections::HashMap<K,V>"));
        assert!(is_map_type_name("OrderedMap"));
        assert!(is_set_type_name("BTreeSet"));
        assert!(is_map_or_set_type_name("Set"));
        assert!(is_stdlib_collection_type_name("VecDeque"));
        assert!(is_collect_turbofish_target_base("HashMap"));
        assert!(is_owned_str_slot_container("ConcurrentMap"));
        assert!(is_stdlib_wrapper_type_base("Option"));
        assert!(!is_stdlib_wrapper_type_base("QuestId"));
        assert!(is_large_collection("IndexMap"));
        assert!(!is_large_collection("Vec"));
        assert!(is_collection_storage_receiver("String"));
        assert!(is_mem_take_stdlib_base("Box"));
        assert!(is_single_elem_iterable_base("BinaryHeap"));
        use crate::parser::ast::types::Type;
        assert!(type_is_vec_container(&Type::Vec(Box::new(Type::Int))));
        assert!(type_is_vec_container(&Type::Parameterized(
            "Vec".into(),
            vec![Type::Int]
        )));
        assert!(!type_is_vec_container(&Type::Custom("HashMap".into())));
    }

    #[test]
    fn type_to_registry_base_covers_stdlib_containers() {
        use crate::parser::ast::types::Type;
        assert_eq!(
            type_to_registry_base(&Type::Vec(Box::new(Type::Int))),
            Some("Vec".into())
        );
        assert_eq!(
            type_to_registry_base(&Type::Option(Box::new(Type::Int))),
            Some("Option".into())
        );
        assert_eq!(
            type_to_registry_base(&Type::Parameterized("HashMap".into(), vec![])),
            Some("HashMap".into())
        );
        assert_eq!(
            type_to_registry_base(&Type::Reference(Box::new(Type::Vec(Box::new(Type::Int))))),
            Some("Vec".into())
        );
        assert_eq!(type_to_registry_base(&Type::String), Some("String".into()));
        assert_eq!(
            type_to_registry_base(&Type::Custom("string".into())),
            Some("String".into())
        );
        assert_eq!(
            type_to_registry_base(&Type::Custom("Grid".into())),
            Some("Grid".into())
        );
        assert!(is_stdlib_collection_or_wrapper(&Type::Vec(Box::new(
            Type::Int
        ))));
        assert!(is_stdlib_collection_or_wrapper(&Type::Reference(Box::new(
            Type::Vec(Box::new(Type::Int))
        ))));
        assert!(!is_stdlib_collection_or_wrapper(&Type::Custom(
            "AppDeps".into()
        )));
    }

    #[test]
    fn test_trait_classification() {
        assert!(is_consuming_operator_trait("Add"));
        assert!(is_consuming_operator_trait("std::ops::Sub"));
        assert!(!is_consuming_operator_trait("Display"));

        assert!(is_ref_receiver_trait("Debug"));
        assert!(is_ref_receiver_trait("Clone"));
        assert!(!is_ref_receiver_trait("Add"));

        assert!(is_owned_self_trait("Into"));
        assert!(is_owned_self_trait("Add"));
        assert!(!is_owned_self_trait("Display"));
    }

    #[test]
    fn test_prelude_or_primitive() {
        assert!(is_prelude_or_primitive("i32"));
        assert!(is_prelude_or_primitive("String"));
        assert!(is_prelude_or_primitive("Self"));
        assert!(!is_prelude_or_primitive("MyType"));
    }

    #[test]
    fn test_float_methods() {
        use crate::analyzer::{stdlib_method_traits, SignatureRegistry};
        use crate::parser::Type;
        let reg = SignatureRegistry::stdlib();
        let f32_ty = Type::Custom("f32".into());
        assert!(stdlib_method_traits::method_preserves_float_receiver(
            "clamp",
            Some(&f32_ty),
            reg
        ));
        assert!(stdlib_method_traits::method_preserves_float_receiver(
            "sin",
            Some(&f32_ty),
            reg
        ));
        assert!(!stdlib_method_traits::method_preserves_float_receiver(
            "push",
            Some(&f32_ty),
            reg
        ));
        let slider = Type::Custom("Slider".into());
        assert!(!stdlib_method_traits::method_preserves_float_receiver(
            "max",
            Some(&slider),
            reg
        ));
    }

    #[test]
    fn test_significant_drop() {
        assert!(has_significant_drop("Mutex"));
        assert!(has_significant_drop("File"));
        assert!(!has_significant_drop("Vec"));
    }

    #[test]
    fn language_level_payload_constructors() {
        assert!(is_option_result_payload_constructor("Some"));
        assert!(is_language_level_payload_call_name("ObjectiveType::Kill"));
        assert!(!is_language_level_payload_call_name("Kill"));
        assert!(!is_enum_variant_constructor_path("FpsCamera::collides"));
        assert!(is_language_level_payload_method("KillEnemies"));
        assert!(!is_language_level_payload_method("depenetrate"));
    }

    #[test]
    fn map_and_set_type_name_helpers() {
        assert!(is_map_type_name("std::collections::HashMap<K,V>"));
        assert!(is_map_type_name("Map"));
        assert!(is_set_type_name("HashSet<String>"));
        assert!(is_stdlib_default_empty_type("Vec"));
        assert!(is_stdlib_default_empty_type("HashMap"));
        assert!(!is_stdlib_default_empty_type("Mutex"));
    }
}

/// Whether a free function's first formal `param` can take `receiver`: the same type constructor, or a formal
/// (or receiver) whose head is not a concrete type (a type parameter, `Self`, `impl Trait`).
pub fn first_formal_accepts_receiver(param: &crate::parser::Type, receiver: &crate::parser::Type) -> bool {
    use crate::parser::Type as T;
    fn head(t: &T) -> Option<String> {
        let name = match t {
            T::Reference(inner) | T::MutableReference(inner) => return head(inner),
            T::Vec(_) | T::Array(..) => "Vec",
            T::Option(_) => "Option",
            T::Result(..) => "Result",
            T::String => "String",
            T::Bool => "bool",
            T::Int | T::Int32 | T::Uint | T::Float => "number",
            T::Tuple(_) => "tuple",
            T::Custom(n) | T::Parameterized(n, _) => {
                let base = n.split('<').next().unwrap_or(n);
                let leaf = base.rsplit("::").next().unwrap_or(base);
                match leaf {
                    "Self" => return None,
                    "string" | "str" | "String" => "String",
                    "vec" | "Vec" => "Vec",
                    "bool" | "char" => leaf,
                    "int" | "uint" | "float" => "number",
                    l if is_primitive_type_name(l) => "number",
                    l if l.len() == 1 && l.chars().all(|c| c.is_ascii_uppercase()) => return None,
                    l => l,
                }
            }
            _ => return None,
        };
        Some(name.to_string())
    }
    match (head(param), head(receiver)) {
        (Some(p), Some(r)) => p == r,
        _ => true,
    }
}

/// Rust primitive scalar type names (`i64`, `f32`, `char`, ...): `i64::from_str_radix` is a type path, not a module path.
pub fn is_primitive_type_name(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
            | "usize" | "f32" | "f64" | "char" | "bool" | "str"
    )
}

/// The associated type an operator trait declares as its result (`type Output = ..;`).
pub fn is_operator_output_type(name: &str) -> bool {
    name == "Output"
}

/// A generic bound that is the `Clone` trait (`T: Clone`).
pub fn is_clone_bound(bound: &str) -> bool {
    bound == "Clone"
}

/// The `consts` module of `std::f32` / `std::f64`: it declares constants, so an import from it names a value.
pub fn is_std_constants_module(module: &str) -> bool {
    module == "consts"
}

/// The iterator adapter `position`, which yields `Option<usize>`.
pub fn is_iterator_position_adapter(method: &str) -> bool {
    method == "position"
}

// =============================================================================
// Callable traits and the iterator type (one declaration each)
// =============================================================================

/// The callable traits a formal can be declared with (`F: Fn(int) -> int`, `impl FnOnce()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallableTrait {
    Fn,
    FnMut,
    FnOnce,
}

impl CallableTrait {
    /// The trait a type spelling names: `Fn`, `FnMut(int) -> int`, `FnOnce<..>`. The trait name is the whole leading
    /// identifier, so a user type that merely begins with these letters (`FnCache`) is not a callable trait.
    pub fn of(spelling: &str) -> Option<CallableTrait> {
        let end = spelling.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(spelling.len());
        match &spelling[..end] {
            "Fn" => Some(CallableTrait::Fn),
            "FnMut" => Some(CallableTrait::FnMut),
            "FnOnce" => Some(CallableTrait::FnOnce),
            _ => None,
        }
    }

    /// May the callable run more than once? (`FnOnce` consumes itself on the call.)
    pub fn may_run_again(self) -> bool {
        !matches!(self, CallableTrait::FnOnce)
    }
}

/// The item type `T` of a declared `Iterator<T>` (the return of a std method that yields an iterator).
pub fn iterator_item(ty: &crate::parser::ast::types::Type) -> Option<&crate::parser::ast::types::Type> {
    match ty {
        crate::parser::ast::types::Type::Parameterized(base, params) if base == ITERATOR_TYPE_NAME && params.len() == 1 => Some(&params[0]),
        _ => None,
    }
}

/// `Iterator` declared without an item type.
pub fn is_untyped_iterator(ty: &crate::parser::ast::types::Type) -> bool {
    matches!(ty, crate::parser::ast::types::Type::Custom(n) if n == ITERATOR_TYPE_NAME)
}

#[cfg(test)]
mod callable_and_iterator_tests {
    use super::*;
    use crate::parser::ast::types::Type;

    #[test]
    fn a_callable_trait_is_the_whole_leading_identifier() {
        assert_eq!(CallableTrait::of("Fn"), Some(CallableTrait::Fn));
        assert_eq!(CallableTrait::of("FnMut(int) -> int"), Some(CallableTrait::FnMut));
        assert_eq!(CallableTrait::of("FnOnce<T>"), Some(CallableTrait::FnOnce));
        // a user type that begins with the same letters is not callable
        for user in ["FnCache", "Fnord", "FnOnceCell", "FnMutex", "fn", "", "Function"] {
            assert_eq!(CallableTrait::of(user), None, "{user}");
        }
        assert!(CallableTrait::Fn.may_run_again() && CallableTrait::FnMut.may_run_again() && !CallableTrait::FnOnce.may_run_again());
    }

    #[test]
    fn the_iterator_item_is_read_from_the_declared_type() {
        let it = Type::Parameterized("Iterator".into(), vec![Type::Int]);
        assert_eq!(iterator_item(&it), Some(&Type::Int));
        assert_eq!(iterator_item(&Type::Parameterized("IteratorState".into(), vec![Type::Int])), None);
        assert_eq!(iterator_item(&Type::Vec(Box::new(Type::Int))), None);
        assert!(is_untyped_iterator(&Type::Custom("Iterator".into())) && !is_untyped_iterator(&it));
    }
}
