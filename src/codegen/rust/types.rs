//! Type conversion from Windjammer types to Rust types

use crate::parser::Type;

/// Windjammer text types: owned Rust form is `String`; borrowed parameters use `&str`.
/// After parser normalization, all string types become `Type::String`. The `Custom` fallback
/// handles legacy metadata from pre-normalization builds.
#[inline]
pub fn is_windjammer_text_type(t: &Type) -> bool {
    crate::ir::formal_predicates::is_windjammer_text_type(t)
}

/// In owned container slots (`Vec<string>`, `Option<string>`, `HashMap` values, etc.),
/// the Windjammer `string` type becomes Rust `String`. The `Custom("str")` fallback
/// handles legacy metadata from pre-normalization builds.
fn type_to_rust_mapped_owned_str_slot(type_: &Type, map_custom: &dyn Fn(&str) -> String) -> String {
    match type_ {
        Type::Custom(name) if name == "str" => "String".to_string(),
        _ => type_to_rust_mapped(type_, map_custom),
    }
}

/// Parse a Windjammer type name from source annotations (closure params, etc.).
pub fn parse_wj_type_name(s: &str) -> Type {
    // `|edit w: T|` is recorded as `w: &mut T`
    if let Some(inner) = s.trim().strip_prefix("&mut ") {
        return Type::MutableReference(Box::new(parse_wj_type_name(inner)));
    }
    if let Some(inner) = s.trim().strip_prefix('&') {
        return Type::Reference(Box::new(parse_wj_type_name(inner)));
    }
    if let Some((base, args)) = parse_wj_angled_type_args(s.trim()) {
        return Type::Parameterized(base, args);
    }
    match s.trim() {
        "string" | "String" => Type::String,
        "str" => Type::Custom("str".into()),
        "int" | "i64" => Type::Int,
        "i32" => Type::Custom("i32".into()),
        "uint" | "u64" | "usize" => Type::Uint,
        "bool" => Type::Bool,
        "char" => Type::Custom("char".into()),
        "f32" => Type::Custom("f32".into()),
        "f64" | "float" => Type::Float,
        other => Type::Custom(other.to_string()),
    }
}

fn parse_wj_angled_type_args(s: &str) -> Option<(String, Vec<Type>)> {
    let open = s.find('<')?;
    let close = s.rfind('>')?;
    if open >= close {
        return None;
    }
    let base = s[..open].trim().to_string();
    let inner = &s[open + 1..close];
    let args = split_wj_top_level_commas(inner)
        .into_iter()
        .map(|part| parse_wj_type_name(part.trim()))
        .collect();
    Some((base, args))
}

fn split_wj_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

/// Whether generic args to this container should use [`type_to_rust_mapped_owned_str_slot`] for
/// `str` (e.g. `HashMap<str, str>` → `HashMap<String, String>`).
fn parameterized_base_uses_owned_str_slots(base: &str) -> bool {
    crate::type_classification::is_owned_str_slot_container(base)
}

/// Convert a Windjammer type to its Rust equivalent
pub fn type_to_rust(type_: &Type) -> String {
    type_to_rust_mapped(type_, &|s| s.to_string())
}

/// Like [`type_to_rust_mapped`], but skips stdlib type mappings (e.g., Map → HashMap) when the
/// type name matches a user-defined import alias.
pub fn type_to_rust_mapped_with_aliases(
    type_: &Type,
    map_custom: &dyn Fn(&str) -> String,
    import_aliases: &std::collections::HashSet<String>,
) -> String {
    match type_ {
        Type::Parameterized(base, args) if import_aliases.contains(base.as_str()) => {
            let rust_args: Vec<String> = args
                .iter()
                .map(|a| type_to_rust_mapped_with_aliases(a, map_custom, import_aliases))
                .collect();
            let base_rust = map_custom(base).replace('.', "::");
            format!("{}<{}>", base_rust, rust_args.join(", "))
        }
        Type::Custom(name) if import_aliases.contains(name.as_str()) => {
            map_custom(name).replace('.', "::")
        }
        _ => type_to_rust_mapped(type_, map_custom),
    }
}

/// Like [`type_to_rust`], but applies `map_custom` to non-special `Custom` names and to
/// `Parameterized` base names (after Signal/Box special cases) before `module.Type` → `module::Type`.
pub fn type_to_rust_mapped(type_: &Type, map_custom: &dyn Fn(&str) -> String) -> String {
    match type_ {
        Type::Int => "i64".to_string(),
        Type::Int32 => "i32".to_string(),
        Type::Uint => "u64".to_string(),
        Type::Float => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::String => "String".to_string(),
        Type::Custom(name) => {
            // Special case: Signal (without type params) -> windjammer_ui::reactivity::Signal
            if name == "Signal" {
                "windjammer_ui::reactivity::Signal".to_string()
            // Special case: "string" as custom type -> String (for type aliases)
            } else if name == "string" {
                "String".to_string()
            // Bare `str` (params, returns): Rust `&str`. Owned slots use
            // [`type_to_rust_mapped_owned_str_slot`]; `Box<str>` is special-cased.
            } else if name == "str" {
                "&str".to_string()
            } else {
                // Convert Windjammer module.Type syntax to Rust module::Type
                map_custom(name).replace('.', "::")
            }
        }
        Type::Generic(name) => name.clone(), // Type parameter: T -> T
        Type::Associated(base, assoc_name) => {
            // Parser may classify some module paths as associated types (`ffi::GpuVertex` before
            // type_parser disambiguation, or edge cases). Apply the same `map_custom` pipeline as
            // `Custom` so `qualify_parent_child_external_path` can insert `ffi::api::...`.
            let dotted = format!("{}::{}", base, assoc_name).replace("::", ".");
            map_custom(&dotted).replace('.', "::")
        }
        Type::TraitObject(trait_name) => format!("dyn {}", trait_name),
        // `dyn Fn(int) -> int` / `impl FnMut(string)`: the parameters follow the function-pointer conventions
        Type::ClosureTrait { kind, params, return_type, dynamic } => {
            let as_pointer = Type::FunctionPointer { params: params.clone(), return_type: return_type.clone() };
            let rendered = type_to_rust_mapped(&as_pointer, map_custom);
            let signature = rendered.strip_prefix("fn").unwrap_or(&rendered);
            format!("{} {}{}", if *dynamic { "dyn" } else { "impl" }, kind, signature)
        }
        Type::ImplTrait(trait_name) => {
            // THE WINDJAMMER WAY: `trait TraitName` in type position.
            // As a bare type (param or return), use static dispatch: `impl Trait`.
            // Context-dependent dynamic dispatch is handled by the surrounding type
            // (Reference, Vec, Box, Option) which check for ImplTrait in their arms.
            format!("impl {}", trait_name)
        }
        Type::Parameterized(base, args) => {
            // ADR-0004 `Task<T>` -> the runtime's task handle
            if base == crate::parser::task_prefix::TASK_TYPE && args.len() == 1 {
                format!("windjammer_runtime::task::Task<{}>", type_to_rust_mapped(&args[0], map_custom))
            // Special case: Signal<T> -> windjammer_ui::reactivity::Signal<T>
            } else if base == "Signal" {
                let rust_args: Vec<String> = args
                    .iter()
                    .map(|a| type_to_rust_mapped(a, map_custom))
                    .collect();
                format!(
                    "windjammer_ui::reactivity::Signal<{}>",
                    rust_args.join(", ")
                )
            // Dynamic dispatch: Box<trait Foo> -> Box<dyn Foo>
            } else if base == "Box" && args.len() == 1 {
                if let Type::ImplTrait(trait_name) = &args[0] {
                    format!("Box<dyn {}>", trait_name)
                } else if matches!(&args[0], Type::Custom(name) if name == "str") {
                    "Box<str>".to_string()
                } else {
                    format!("Box<{}>", type_to_rust_mapped(&args[0], map_custom))
                }
            // Windjammer stdlib Map<K,V> -> std::collections::HashMap<K,V>
            } else if base == "Map" && args.len() == 2 {
                let rust_args: Vec<String> = args
                    .iter()
                    .map(|a| type_to_rust_mapped_owned_str_slot(a, map_custom))
                    .collect();
                format!("HashMap<{}>", rust_args.join(", "))
            // OrderedMap<K,V> -> BTreeMap (insertion-ordered sorted map)
            } else if base == "OrderedMap" && args.len() == 2 {
                let rust_args: Vec<String> = args
                    .iter()
                    .map(|a| type_to_rust_mapped_owned_str_slot(a, map_custom))
                    .collect();
                format!("BTreeMap<{}>", rust_args.join(", "))
            // SlotMap / ConcurrentMap -> HashMap stubs until dedicated backends
            } else if (base == "SlotMap" || base == "ConcurrentMap") && args.len() == 2 {
                let rust_args: Vec<String> = args
                    .iter()
                    .map(|a| type_to_rust_mapped_owned_str_slot(a, map_custom))
                    .collect();
                format!("HashMap<{}>", rust_args.join(", "))
            } else {
                // Generic type: Vec<T> -> Vec<T>, HashMap<K, V> -> HashMap<K, V>
                let base_rust = map_custom(base).replace('.', "::");
                let map_arg = |a: &Type| -> String {
                    if parameterized_base_uses_owned_str_slots(base) {
                        type_to_rust_mapped_owned_str_slot(a, map_custom)
                    } else {
                        type_to_rust_mapped(a, map_custom)
                    }
                };
                format!(
                    "{}<{}>",
                    base_rust,
                    args.iter().map(map_arg).collect::<Vec<_>>().join(", ")
                )
            }
        }
        Type::Option(inner) => {
            // Dynamic dispatch: Option<trait Foo> -> Option<Box<dyn Foo>>
            if let Type::ImplTrait(trait_name) = &**inner {
                format!("Option<Box<dyn {}>>", trait_name)
            } else {
                format!(
                    "Option<{}>",
                    type_to_rust_mapped_owned_str_slot(inner, map_custom)
                )
            }
        }
        Type::Result(ok, err) => {
            // Special case: Result<T, string> -> Result<T, String>
            // In Windjammer, `string` is the type, but Rust uses `String` for owned strings
            let ok_rust = type_to_rust_mapped_owned_str_slot(ok, map_custom);
            let err_rust = type_to_rust_mapped_owned_str_slot(err, map_custom);
            format!("Result<{}, {}>", ok_rust, err_rust)
        }
        Type::Vec(inner) => {
            // Dynamic dispatch: Vec<trait Foo> -> Vec<Box<dyn Foo>> (heterogeneous collection)
            if let Type::ImplTrait(trait_name) = &**inner {
                format!("Vec<Box<dyn {}>>", trait_name)
            } else {
                format!(
                    "Vec<{}>",
                    type_to_rust_mapped_owned_str_slot(inner, map_custom)
                )
            }
        }
        Type::Array(inner, size) => {
            format!("[{}; {}]", type_to_rust_mapped(inner, map_custom), size)
        }
        Type::Reference(inner) => {
            // Special case: &[T] (slice) vs &Vec<T>
            if let Type::Vec(elem) = &**inner {
                format!("&[{}]", type_to_rust_mapped(elem, map_custom))
            // Special case: &[T; N] stays as &[T; N]
            } else if let Type::Array(elem, size) = &**inner {
                format!("&[{}; {}]", type_to_rust_mapped(elem, map_custom), size)
            // Phase 2: inferred &str (Reference(Custom("str")))
            } else if matches!(&**inner, Type::Custom(s) if s == "str") {
                "&str".to_string()
            // Explicit Rust FFI: &'static str
            } else if matches!(&**inner, Type::Custom(s) if s == "static_str") {
                "&'static str".to_string()
            // Vec<String>::contains and similar need &String, not &str
            } else if matches!(&**inner, Type::String) {
                "&String".to_string()
            // Windjammer `string` API default: borrowed → &str
            } else if is_windjammer_text_type(inner) {
                "&str".to_string()
            // Special case: &dyn Trait (don't box when already a reference)
            } else if let Type::TraitObject(trait_name) = &**inner {
                format!("&dyn {}", trait_name)
            // Dynamic dispatch: &trait Foo -> &dyn Foo
            } else if let Type::ImplTrait(trait_name) = &**inner {
                format!("&dyn {}", trait_name)
            } else {
                format!("&{}", type_to_rust_mapped(inner, map_custom))
            }
        }
        Type::MutableReference(inner) => {
            // Special case: &mut dyn Trait (don't box when already a reference)
            if let Type::TraitObject(trait_name) = &**inner {
                format!("&mut dyn {}", trait_name)
            // Dynamic dispatch: &mut trait Foo -> &mut dyn Foo
            } else if let Type::ImplTrait(trait_name) = &**inner {
                format!("&mut dyn {}", trait_name)
            } else {
                // FIXED: Don't convert &mut Vec<T> to &mut [T] - slices can't push/pop!
                // Always preserve the exact inner type with &mut prefix
                format!("&mut {}", type_to_rust_mapped(inner, map_custom))
            }
        }
        Type::RawPointer { mutable, pointee } => {
            // TDD: Raw pointer types for FFI
            // *const T -> *const T, *mut T -> *mut T
            if *mutable {
                format!("*mut {}", type_to_rust_mapped(pointee, map_custom))
            } else {
                format!("*const {}", type_to_rust_mapped(pointee, map_custom))
            }
        }
        Type::Tuple(types) => {
            let rust_types: Vec<String> = types
                .iter()
                .map(|t| type_to_rust_mapped(t, map_custom))
                .collect();
            format!("({})", rust_types.join(", "))
        }
        Type::Infer => "_".to_string(), // Type inference placeholder
        Type::FunctionPointer {
            params,
            return_type,
        } => {
            // WINDJAMMER DESIGN: Function pointers use &str (not &String!)
            // fn(string, i32) → fn(&str, i32) - idiomatic Rust, no Clippy warnings
            // fn(vec: Vec<T>) → fn(&Vec<T>) - borrowed for non-Copy types
            let param_strs: Vec<String> = params
                .iter()
                .map(|ty| {
                    match ty {
                        // WINDJAMMER DESIGN: String → &str for borrowed parameters
                        Type::String => "&str".to_string(),
                        Type::Custom(name) if name == "string" => "&str".to_string(),
                        // Already explicit references - keep as-is
                        Type::Reference(_) | Type::MutableReference(_) => {
                            type_to_rust_mapped(ty, map_custom)
                        }
                        // Copy types - pass by value
                        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => {
                            type_to_rust_mapped(ty, map_custom)
                        }
                        Type::Custom(name)
                            if matches!(
                                name.as_str(),
                                "i32"
                                    | "i64"
                                    | "u32"
                                    | "u64"
                                    | "f32"
                                    | "f64"
                                    | "bool"
                                    | "char"
                                    | "usize"
                                    | "isize"
                            ) =>
                        {
                            type_to_rust_mapped(ty, map_custom)
                        }
                        // Everything else - keep as-is (explicit types are respected)
                        _ => type_to_rust_mapped(ty, map_custom),
                    }
                })
                .collect();
            if let Some(ret) = return_type {
                format!(
                    "fn({}) -> {}",
                    param_strs.join(", "),
                    type_to_rust_mapped(ret, map_custom)
                )
            } else {
                format!("fn({})", param_strs.join(", "))
            }
        }
    }
}

/// Whether a named function parameter already generates as a Rust reference (`&str`,
/// `&T`, `&mut T`), so callers should NOT prepend another `&`.
///
/// This covers three cases:
///  1. Explicit `Reference` / `MutableReference` in the AST type.
///  2. `Custom("str")` — legacy pre-normalization `str` that maps to `&str`.
///  3. The ownership analyzer has inferred the parameter as borrowed
///     (`inferred_borrowed_params` contains the name) — the formal Rust parameter
///     becomes `&str` (for text types) or `&T` (for structs/enums).
///
/// **Why text types need special attention:** After parser normalization, `str`
/// becomes `Type::String`. When the ownership analyzer infers a `Type::String`
/// parameter as borrowed, the formal parameter generates as `&str` in Rust.
/// All three representations (`Custom("str")`, `String` + borrowed,
/// `Reference(Custom("str"))`) produce `&str`; `Reference(String)` produces `&String`.
///
/// All call-sites that decide whether to add `&` to a method argument MUST use
/// this function instead of ad-hoc inline checks.
pub fn param_generates_as_rust_ref(
    param_type: &Type,
    param_name: &str,
    inferred_borrowed_params: &std::collections::HashSet<String>,
) -> bool {
    matches!(param_type, Type::Custom(s) if s == "str")
        || matches!(param_type, Type::Reference(_) | Type::MutableReference(_))
        || inferred_borrowed_params.contains(param_name)
}

/// Check if a type contains any references (including nested in Option, Result, etc.)
pub fn type_contains_reference(type_: &Type) -> bool {
    match type_ {
        Type::Reference(_) | Type::MutableReference(_) => true,
        // TDD: Raw pointers are NOT references (different lifetime rules)
        Type::RawPointer { .. } => false,
        Type::Option(inner) => type_contains_reference(inner),
        Type::Result(ok, err) => type_contains_reference(ok) || type_contains_reference(err),
        Type::Vec(inner) => type_contains_reference(inner),
        Type::Array(inner, _) => type_contains_reference(inner),
        Type::Tuple(types) => types.iter().any(type_contains_reference),
        Type::Parameterized(_, args) => args.iter().any(type_contains_reference),
        _ => false,
    }
}

/// True when `ty` still mentions an unbound fn type param (`T`, `K`, `T1`, …).
/// Emitting such a type as a Rust let ascription (`let x: Sender<T> = …`) is invalid
/// outside a generic fn — leave inference to rustc instead (P3.342).
pub fn type_contains_unbound_generic_param(type_: &Type) -> bool {
    match type_ {
        Type::Generic(_) | Type::Custom(_)
            if crate::analyzer::Analyzer::is_generic_type_param(type_) =>
        {
            true
        }
        Type::Option(inner) | Type::Vec(inner) | Type::Array(inner, _) => {
            type_contains_unbound_generic_param(inner)
        }
        Type::Result(ok, err) => {
            type_contains_unbound_generic_param(ok) || type_contains_unbound_generic_param(err)
        }
        Type::Tuple(types) | Type::Parameterized(_, types) => {
            types.iter().any(type_contains_unbound_generic_param)
        }
        Type::Reference(inner) | Type::MutableReference(inner) => {
            type_contains_unbound_generic_param(inner)
        }
        _ => false,
    }
}

/// Convert a Windjammer type to Rust, adding lifetime 'a to all references.
/// Used when the function signature requires explicit lifetime annotations.
pub fn type_to_rust_with_lifetime(type_: &Type) -> String {
    match type_ {
        Type::Reference(inner) => {
            // Special case: &Vec<T> → &'a [T]
            if let Type::Vec(elem) = &**inner {
                format!("&'a [{}]", type_to_rust_with_lifetime(elem))
            // Special case: &[T; N]
            } else if let Type::Array(elem, size) = &**inner {
                format!("&'a [{}; {}]", type_to_rust_with_lifetime(elem), size)
            // Special case: &String → &'a str
            } else if is_windjammer_text_type(inner) {
                "&'a str".to_string()
            // Dynamic dispatch references
            } else if let Type::TraitObject(trait_name) = &**inner {
                format!("&'a dyn {}", trait_name)
            } else if let Type::ImplTrait(trait_name) = &**inner {
                format!("&'a dyn {}", trait_name)
            } else {
                format!("&'a {}", type_to_rust_with_lifetime(inner))
            }
        }
        Type::MutableReference(inner) => {
            if let Type::TraitObject(trait_name) = &**inner {
                format!("&'a mut dyn {}", trait_name)
            } else if let Type::ImplTrait(trait_name) = &**inner {
                format!("&'a mut dyn {}", trait_name)
            } else {
                format!("&'a mut {}", type_to_rust_with_lifetime(inner))
            }
        }
        // TDD: Raw pointers don't have lifetimes (unsafe, FFI)
        Type::RawPointer { mutable, pointee } => {
            if *mutable {
                format!("*mut {}", type_to_rust(pointee))
            } else {
                format!("*const {}", type_to_rust(pointee))
            }
        }
        // For container types, recurse to add lifetime to nested references
        Type::Option(inner) => format!("Option<{}>", type_to_rust_with_lifetime(inner)),
        Type::Result(ok, err) => format!(
            "Result<{}, {}>",
            type_to_rust_with_lifetime(ok),
            type_to_rust_with_lifetime(err)
        ),
        Type::Tuple(types) => {
            let rust_types: Vec<String> = types.iter().map(type_to_rust_with_lifetime).collect();
            format!("({})", rust_types.join(", "))
        }
        Type::Parameterized(base, args) => {
            let rust_args: Vec<String> = args.iter().map(type_to_rust_with_lifetime).collect();
            format!("{}<{}>", base, rust_args.join(", "))
        }
        // Non-reference types: delegate to standard conversion
        _ => type_to_rust(type_),
    }
}

/// Whether a function return type is `Vec<&T>` / `Vec<&mut T>` (either AST shape).
pub(crate) fn return_type_is_vec_of_shared_refs(rt: Option<&Type>) -> bool {
    match rt {
        Some(ty) if crate::type_classification::type_is_vec_container(ty) => match ty {
            Type::Vec(inner) => {
                matches!(**inner, Type::Reference(_) | Type::MutableReference(_))
            }
            Type::Parameterized(_, args) if args.len() == 1 => {
                matches!(args[0], Type::Reference(_) | Type::MutableReference(_))
            }
            Type::Reference(inner) | Type::MutableReference(inner) => {
                return_type_is_vec_of_shared_refs(Some(inner))
            }
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_primitive_types() {
        assert_eq!(type_to_rust(&Type::Int), "i64");
        assert_eq!(type_to_rust(&Type::String), "String");
        assert_eq!(type_to_rust(&Type::Bool), "bool");
    }

    #[test]
    fn test_reference_types() {
        // Phase 2 &str (inferred string-ref optimization)
        assert_eq!(
            type_to_rust(&Type::Reference(Box::new(Type::Custom("str".to_string())))),
            "&str"
        );
        // &String for contains/Vec<String> passthrough (inferred Reference(String))
        assert_eq!(
            type_to_rust(&Type::Reference(Box::new(Type::String))),
            "&String"
        );
        assert_eq!(type_to_rust(&Type::Reference(Box::new(Type::Int))), "&i64");
    }

    #[test]
    fn test_generic_types() {
        assert_eq!(type_to_rust(&Type::Vec(Box::new(Type::Int))), "Vec<i64>");
        assert_eq!(
            type_to_rust(&Type::Option(Box::new(Type::String))),
            "Option<String>"
        );
    }

    // =========================================================================
    // ImplTrait dispatch inference tests
    // =========================================================================

    #[test]
    fn test_impl_trait_bare_generates_static_dispatch() {
        // trait Foo in bare position -> impl Foo (static dispatch)
        assert_eq!(
            type_to_rust(&Type::ImplTrait("Describable".to_string())),
            "impl Describable"
        );
    }

    #[test]
    fn test_impl_trait_in_reference_generates_dyn() {
        // &trait Foo -> &dyn Foo (dynamic dispatch)
        assert_eq!(
            type_to_rust(&Type::Reference(Box::new(Type::ImplTrait(
                "Describable".to_string()
            )))),
            "&dyn Describable"
        );
    }

    #[test]
    fn test_impl_trait_in_mut_reference_generates_dyn() {
        // &mut trait Foo -> &mut dyn Foo
        assert_eq!(
            type_to_rust(&Type::MutableReference(Box::new(Type::ImplTrait(
                "Resettable".to_string()
            )))),
            "&mut dyn Resettable"
        );
    }

    #[test]
    fn test_impl_trait_in_vec_generates_boxed_dyn() {
        // Vec<trait Foo> -> Vec<Box<dyn Foo>>
        assert_eq!(
            type_to_rust(&Type::Vec(Box::new(Type::ImplTrait(
                "Describable".to_string()
            )))),
            "Vec<Box<dyn Describable>>"
        );
    }

    #[test]
    fn test_impl_trait_in_option_generates_boxed_dyn() {
        // Option<trait Foo> -> Option<Box<dyn Foo>>
        assert_eq!(
            type_to_rust(&Type::Option(Box::new(Type::ImplTrait(
                "Handler".to_string()
            )))),
            "Option<Box<dyn Handler>>"
        );
    }

    #[test]
    fn test_impl_trait_in_box_generates_dyn() {
        // Box<trait Foo> -> Box<dyn Foo>
        assert_eq!(
            type_to_rust(&Type::Parameterized(
                "Box".to_string(),
                vec![Type::ImplTrait("System".to_string())]
            )),
            "Box<dyn System>"
        );
    }

    // =========================================================================
    // param_generates_as_rust_ref tests
    // =========================================================================

    #[test]
    fn test_param_ref_explicit_reference() {
        let borrowed = std::collections::HashSet::new();
        assert!(param_generates_as_rust_ref(
            &Type::Reference(Box::new(Type::Custom("Config".into()))),
            "cfg",
            &borrowed,
        ));
    }

    #[test]
    fn test_param_ref_custom_str() {
        let borrowed = std::collections::HashSet::new();
        assert!(param_generates_as_rust_ref(
            &Type::Custom("str".into()),
            "key",
            &borrowed,
        ));
    }

    #[test]
    fn test_param_ref_type_string_inferred_borrowed() {
        let mut borrowed = std::collections::HashSet::new();
        borrowed.insert("key".to_string());
        assert!(param_generates_as_rust_ref(&Type::String, "key", &borrowed));
    }

    #[test]
    fn test_param_ref_type_string_not_borrowed() {
        let borrowed = std::collections::HashSet::new();
        assert!(!param_generates_as_rust_ref(
            &Type::String,
            "key",
            &borrowed
        ));
    }

    #[test]
    fn test_param_ref_owned_struct_not_borrowed() {
        let borrowed = std::collections::HashSet::new();
        assert!(!param_generates_as_rust_ref(
            &Type::Custom("Config".into()),
            "cfg",
            &borrowed,
        ));
    }

    #[test]
    fn test_param_ref_struct_inferred_borrowed() {
        let mut borrowed = std::collections::HashSet::new();
        borrowed.insert("cfg".to_string());
        assert!(param_generates_as_rust_ref(
            &Type::Custom("Config".into()),
            "cfg",
            &borrowed,
        ));
    }
}
