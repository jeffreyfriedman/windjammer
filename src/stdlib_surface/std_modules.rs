//! Which `std::<module>` a program may name. A module is *internal* when only the runtime and the compiler's own output may
//! use it (`std::caps`: the run-time capability gate; a program that reached it could lift the gate, ADR-0009). Any other
//! name must be a Windjammer std module (a `std/` file or a runtime module) or a module or macro of Rust's `std`, which a
//! compiled program uses as it is written.

/// Std modules no program and no dependency may import or call: `wj check`, `wj build` and `wj run` refuse them (WJ0006).
pub const INTERNAL: &[&str] = &["caps"];

/// Heads under which a program can spell an internal module: `std::caps`, `windjammer_runtime::caps`.
pub const INTERNAL_HEADS: &[&str] = &["std", "windjammer_runtime"];

/// Is `std::<module>` internal to the runtime?
pub fn is_internal(module: &str) -> bool {
    INTERNAL.contains(&module)
}

/// `Some(module)` when the path segments `head::module::..` name an internal std module.
pub fn internal_in<'a>(head: &str, module: &'a str) -> Option<&'a str> {
    (INTERNAL_HEADS.contains(&head) && is_internal(module)).then_some(module)
}

/// Modules and root macros of Rust's `std` (stable and unstable) that a compiled program may import as `std::<name>`.
const RUST_STD: &[&str] = &[
    "alloc", "any", "arch", "array", "ascii", "assert_matches", "async_iter", "autodiff", "backtrace", "borrow", "boxed",
    "bstr", "cell", "char", "clone", "cmp", "collections", "convert", "default", "env", "error", "f16", "f32", "f64", "f128",
    "ffi", "fmt", "fs", "future", "hash", "hint", "i8", "i16", "i32", "i64", "i128", "intrinsics", "io", "isize", "iter",
    "marker", "mem", "net", "num", "ops", "option", "os", "panic", "pat", "path", "pin", "prelude", "primitive", "process",
    "ptr", "random", "range", "rc", "result", "simd", "slice", "str", "string", "sync", "task", "thread", "time", "u8",
    "u16", "u32", "u64", "u128", "unsafe_binder", "usize", "vec",
    // root macros (`use std::format`)
    "assert", "assert_eq", "assert_ne", "cfg", "column", "compile_error", "concat", "dbg", "debug_assert",
    "debug_assert_eq", "debug_assert_ne", "eprint", "eprintln", "file", "format", "format_args", "include",
    "include_bytes", "include_str", "is_x86_feature_detected", "line", "matches", "module_path", "option_env", "print",
    "println", "stringify", "thread_local", "todo", "unimplemented", "unreachable", "write", "writeln",
];

/// Is `std::<module>` something a program can import: a Windjammer std module (internal ones included: refusing those is
/// [`is_internal`]'s job) or a Rust `std` module or macro?
pub fn exists(module: &str) -> bool {
    if RUST_STD.contains(&module) || super::std_functions::module(module).is_some() || super::std_functions::items(module).is_some() {
        return true;
    }
    let in_std_dir = crate::embedded_assets::files(crate::embedded_assets::Asset::StdWj).iter().any(|(rel, _)| {
        let first = rel.split('/').next().unwrap_or(rel);
        first == module || first.strip_suffix(".wj").or_else(|| first.strip_suffix(".wji")) == Some(module)
    });
    in_std_dir || {
        let registry = crate::analyzer::SignatureRegistry::stdlib();
        registry.has_runtime_std_module(module) || registry.runtime_rust_stem(module).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_is_internal_and_cap_is_not() {
        assert!(is_internal("caps"));
        assert!(!is_internal("cap"));
        assert_eq!(internal_in("std", "caps"), Some("caps"));
        assert_eq!(internal_in("windjammer_runtime", "caps"), Some("caps"));
        assert_eq!(internal_in("app", "caps"), None);
    }

    #[test]
    fn known_and_unknown_modules() {
        for m in ["fs", "strings", "collections", "fmt", "cap", "test", "arena", "async_runtime", "println"] {
            assert!(exists(m), "{m}");
        }
        assert!(!exists("no_such_std_module"));
    }
}
