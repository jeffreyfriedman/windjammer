//! Which `std::<module>` a program may name. A module is *internal* when only the runtime and the compiler's own output may
//! use it (`std::caps`: the run-time capability gate; a program that reached it could lift the gate, ADR-0009). Any other
//! name must be a Windjammer std module (a `std/` file or a runtime module) or a module or macro of Rust's `std`, which a
//! compiled program uses as it is written.

/// What a `std::<name>` is. A name can be more than one (`fs` is a Windjammer module and a Rust module).
pub mod kind {
    /// A Windjammer std module: a `std/` source, a runtime module, or a module of the declared std surface.
    pub const WINDJAMMER: u8 = 1;
    /// A module of Rust's `std` (stable or unstable), which a compiled program uses as it is written.
    pub const RUST: u8 = 2;
    /// A root macro of Rust's `std` (`use std::format`).
    pub const RUST_MACRO: u8 = 4;
    /// Internal to the runtime: no program and no dependency may name it (`std::caps`, ADR-0009).
    pub const INTERNAL: u8 = 8;
}

use kind::{INTERNAL, RUST, RUST_MACRO, WINDJAMMER};

/// Every name `std::<name>` can be, sorted by name: the one table every engine's check reads (`exists`, `lookup`,
/// `is_internal`). The Windjammer entries are exactly the `std/` sources, the runtime modules and the modules of the
/// declared surface (`std_functions`); a test in `check::internal_std` fails when either side changes without the other.
const MODULES: &[(&str, u8)] = &[
    ("alloc", RUST),
    ("any", RUST),
    ("arch", RUST),
    ("arena", WINDJAMMER),
    ("array", RUST),
    ("ascii", RUST),
    ("assert", RUST_MACRO),
    ("assert_eq", RUST_MACRO),
    ("assert_matches", RUST),
    ("assert_ne", RUST_MACRO),
    ("async", WINDJAMMER),
    ("async_iter", RUST),
    ("async_runtime", WINDJAMMER),
    ("autodiff", RUST),
    ("backtrace", RUST),
    ("basic_test", WINDJAMMER),
    ("bench", WINDJAMMER),
    ("borrow", RUST),
    ("boxed", RUST),
    ("bstr", RUST),
    ("cap", WINDJAMMER),
    ("caps", WINDJAMMER | INTERNAL),
    ("caps_core", WINDJAMMER | INTERNAL),
    ("cell", RUST),
    ("cfg", RUST_MACRO),
    ("char", RUST),
    ("cli", WINDJAMMER),
    ("clone", RUST),
    ("cmp", RUST),
    ("collections", WINDJAMMER | RUST),
    ("column", RUST_MACRO),
    ("compile_error", RUST_MACRO),
    ("compress", WINDJAMMER),
    ("compute", WINDJAMMER),
    ("concat", RUST_MACRO),
    ("config", WINDJAMMER),
    ("contracts", WINDJAMMER),
    ("convert", RUST),
    ("crypto", WINDJAMMER),
    ("csv", WINDJAMMER),
    ("csv_mod", WINDJAMMER),
    ("db", WINDJAMMER),
    ("db_pg_decode", WINDJAMMER),
    ("dbg", RUST_MACRO),
    ("debug_assert", RUST_MACRO),
    ("debug_assert_eq", RUST_MACRO),
    ("debug_assert_ne", RUST_MACRO),
    ("default", RUST),
    ("dialog", WINDJAMMER),
    ("doc_test", WINDJAMMER),
    ("durable", WINDJAMMER),
    ("encoding", WINDJAMMER),
    ("enumerable", WINDJAMMER),
    ("env", WINDJAMMER | RUST),
    ("eprint", RUST_MACRO),
    ("eprintln", RUST_MACRO),
    ("error", RUST),
    ("f128", RUST),
    ("f16", RUST),
    ("f32", RUST),
    ("f64", RUST),
    ("ffi", WINDJAMMER | RUST),
    ("file", RUST_MACRO),
    ("fixtures", WINDJAMMER),
    ("fmt", RUST),
    ("format", RUST_MACRO),
    ("format_args", RUST_MACRO),
    ("fs", WINDJAMMER | RUST),
    ("future", RUST),
    ("hash", RUST),
    ("hint", RUST),
    ("http", WINDJAMMER),
    ("i128", RUST),
    ("i16", RUST),
    ("i32", RUST),
    ("i64", RUST),
    ("i8", RUST),
    ("include", RUST_MACRO),
    ("include_bytes", RUST_MACRO),
    ("include_str", RUST_MACRO),
    ("intrinsics", RUST),
    ("io", WINDJAMMER | RUST),
    ("is_x86_feature_detected", RUST_MACRO),
    ("isize", RUST),
    ("iter", RUST),
    ("json", WINDJAMMER),
    ("jwt", WINDJAMMER),
    ("line", RUST_MACRO),
    ("log", WINDJAMMER),
    ("log_mod", WINDJAMMER),
    ("map", WINDJAMMER),
    ("marker", WINDJAMMER | RUST),
    ("matches", RUST_MACRO),
    ("math", WINDJAMMER),
    ("mcp", WINDJAMMER),
    ("mem", RUST),
    ("mime", WINDJAMMER),
    ("mock", WINDJAMMER),
    ("mock_function", WINDJAMMER),
    ("mock_interface", WINDJAMMER),
    ("module_path", RUST_MACRO),
    ("net", WINDJAMMER | RUST),
    ("num", RUST),
    ("ops", RUST),
    ("option", RUST),
    ("option_env", RUST_MACRO),
    ("os", RUST),
    ("panic", RUST),
    ("pat", RUST),
    ("path", WINDJAMMER | RUST),
    ("pin", RUST),
    ("platform", WINDJAMMER),
    ("prelude", RUST),
    ("primitive", RUST),
    ("print", RUST_MACRO),
    ("println", RUST_MACRO),
    ("process", WINDJAMMER | RUST),
    ("profiling", WINDJAMMER),
    ("property", WINDJAMMER),
    ("ptr", RUST),
    ("random", WINDJAMMER | RUST),
    ("range", RUST),
    ("rc", RUST),
    ("regex", WINDJAMMER),
    ("regex_mod", WINDJAMMER),
    ("result", RUST),
    ("runtime", WINDJAMMER),
    ("rust_core", WINDJAMMER),
    ("setup_teardown", WINDJAMMER),
    ("simd", RUST),
    ("slice", RUST),
    ("storage", WINDJAMMER),
    ("str", RUST),
    ("string", RUST),
    ("stringify", RUST_MACRO),
    ("strings", WINDJAMMER),
    ("subprocess", WINDJAMMER),
    ("sync", WINDJAMMER | RUST),
    ("task", WINDJAMMER | RUST),
    ("test", WINDJAMMER),
    ("test_output", WINDJAMMER),
    ("test_simple", WINDJAMMER),
    ("thread", WINDJAMMER | RUST),
    ("thread_local", RUST_MACRO),
    ("time", WINDJAMMER | RUST),
    ("timeout", WINDJAMMER),
    ("todo", RUST_MACRO),
    ("u128", RUST),
    ("u16", RUST),
    ("u32", RUST),
    ("u64", RUST),
    ("u8", RUST),
    ("unimplemented", RUST_MACRO),
    ("unreachable", RUST_MACRO),
    ("unsafe_binder", RUST),
    ("url", WINDJAMMER),
    ("usize", RUST),
    ("uuid", WINDJAMMER),
    ("vec", RUST),
    ("write", RUST_MACRO),
    ("writeln", RUST_MACRO),
    ("yaml", WINDJAMMER),
];

/// What `std::<name>` is (a union of `kind` bits), or `None` when std has no such module or macro.
pub fn lookup(name: &str) -> Option<u8> {
    MODULES.binary_search_by(|(n, _)| n.cmp(&name)).ok().map(|i| MODULES[i].1)
}

/// Does `std::<name>` exist: a Windjammer std module (internal ones included: refusing those is `is_internal`'s job) or a
/// Rust `std` module or macro?
pub fn exists(name: &str) -> bool {
    lookup(name).is_some()
}

/// Is `std::<name>` internal to the runtime?
pub fn is_internal(name: &str) -> bool {
    lookup(name).is_some_and(|k| k & INTERNAL != 0)
}

/// The modules internal to the runtime (today `caps`).
pub fn internal() -> impl Iterator<Item = &'static str> {
    MODULES.iter().filter(|(_, k)| k & INTERNAL != 0).map(|(n, _)| *n)
}

/// The names of every Windjammer std module in the table (what `check::internal_std` compares the sources against).
pub fn windjammer() -> impl Iterator<Item = &'static str> {
    MODULES.iter().filter(|(_, k)| k & WINDJAMMER != 0).map(|(n, _)| *n)
}

/// Heads under which a program can spell an internal module: `std::caps`, `windjammer_runtime::caps`.
pub const INTERNAL_HEADS: &[&str] = &["std", "windjammer_runtime"];

/// `Some(module)` when the path segments `head::module::..` name an internal std module.
pub fn internal_in<'a>(head: &str, module: &'a str) -> Option<&'a str> {
    (INTERNAL_HEADS.contains(&head) && is_internal(module)).then_some(module)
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
        assert_eq!(internal().collect::<Vec<_>>(), vec!["caps", "caps_core"]);
    }

    #[test]
    fn the_table_is_sorted_and_every_entry_is_something() {
        assert!(MODULES.windows(2).all(|w| w[0].0 < w[1].0), "MODULES must stay sorted by name (lookup binary-searches it)");
        assert!(MODULES.iter().all(|(_, k)| *k != 0));
        for m in ["fs", "strings", "fmt", "cap", "println", "caps"] {
            assert!(exists(m), "{m}");
        }
        assert!(!exists("no_such_std_module"));
    }
}
