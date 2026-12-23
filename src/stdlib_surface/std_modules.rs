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
    /// A module of Rust's `std` that reaches nothing a grant governs (no file, process, network, environment, console or
    /// clock): values, collections, formatting, threads, synchronization. A path into any other Rust `std` module must be
    /// one std declares (`check::std_calls`), so that the effect analysis and the grant see every call.
    pub const PURE: u8 = 16;
}

use kind::{INTERNAL, PURE, RUST, RUST_MACRO, WINDJAMMER};

/// Every name `std::<name>` can be, sorted by name: the one table every engine's check reads (`exists`, `lookup`,
/// `is_internal`). The Windjammer entries are exactly the `std/` sources, the runtime modules and the modules of the
/// declared surface (`std_functions`); a test in `check::internal_std` fails when either side changes without the other.
const MODULES: &[(&str, u8)] = &[
    ("alloc", RUST),
    ("any", RUST | PURE),
    ("arch", RUST),
    ("arena", WINDJAMMER),
    ("array", RUST | PURE),
    ("ascii", RUST | PURE),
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
    ("borrow", RUST | PURE),
    ("boxed", RUST | PURE),
    ("bstr", RUST),
    ("cap", WINDJAMMER),
    ("caps", WINDJAMMER | INTERNAL),
    ("caps_core", WINDJAMMER | INTERNAL),
    ("cell", RUST | PURE),
    ("cfg", RUST_MACRO),
    ("char", RUST | PURE),
    ("cli", WINDJAMMER),
    ("clone", RUST | PURE),
    ("cmp", RUST | PURE),
    ("collections", WINDJAMMER | RUST | PURE),
    ("column", RUST_MACRO),
    ("compile_error", RUST_MACRO),
    ("compress", WINDJAMMER),
    ("compute", WINDJAMMER),
    ("concat", RUST_MACRO),
    ("config", WINDJAMMER),
    ("contracts", WINDJAMMER),
    ("convert", RUST | PURE),
    ("crypto", WINDJAMMER),
    ("csv", WINDJAMMER),
    ("csv_mod", WINDJAMMER),
    ("db", WINDJAMMER),
    ("db_pg_decode", WINDJAMMER),
    ("dbg", RUST_MACRO),
    ("debug_assert", RUST_MACRO),
    ("debug_assert_eq", RUST_MACRO),
    ("debug_assert_ne", RUST_MACRO),
    ("default", RUST | PURE),
    ("dialog", WINDJAMMER),
    ("doc_test", WINDJAMMER),
    ("durable", WINDJAMMER),
    ("encoding", WINDJAMMER),
    ("enumerable", WINDJAMMER),
    ("env", WINDJAMMER | RUST),
    ("eprint", RUST_MACRO),
    ("eprintln", RUST_MACRO),
    ("error", RUST | PURE),
    ("f128", RUST | PURE),
    ("f16", RUST | PURE),
    ("f32", RUST | PURE),
    ("f64", RUST | PURE),
    ("ffi", WINDJAMMER | RUST | PURE),
    ("file", RUST_MACRO),
    ("fixtures", WINDJAMMER),
    ("fmt", RUST | PURE),
    ("format", RUST_MACRO),
    ("format_args", RUST_MACRO),
    ("fs", WINDJAMMER | RUST),
    ("future", RUST | PURE),
    ("hash", RUST | PURE),
    ("hint", RUST | PURE),
    ("http", WINDJAMMER),
    ("i128", RUST | PURE),
    ("i16", RUST | PURE),
    ("i32", RUST | PURE),
    ("i64", RUST | PURE),
    ("i8", RUST | PURE),
    ("include", RUST_MACRO),
    ("include_bytes", RUST_MACRO),
    ("include_str", RUST_MACRO),
    ("intrinsics", RUST),
    ("io", WINDJAMMER | RUST),
    ("is_x86_feature_detected", RUST_MACRO),
    ("isize", RUST | PURE),
    ("iter", RUST | PURE),
    ("json", WINDJAMMER),
    ("jwt", WINDJAMMER),
    ("line", RUST_MACRO),
    ("log", WINDJAMMER),
    ("log_mod", WINDJAMMER),
    ("map", WINDJAMMER),
    ("marker", WINDJAMMER | RUST | PURE),
    ("matches", RUST_MACRO),
    ("math", WINDJAMMER),
    ("mcp", WINDJAMMER),
    ("mem", RUST | PURE),
    ("mime", WINDJAMMER),
    ("mock", WINDJAMMER),
    ("mock_function", WINDJAMMER),
    ("mock_interface", WINDJAMMER),
    ("module_path", RUST_MACRO),
    ("net", WINDJAMMER | RUST),
    ("num", RUST | PURE),
    ("ops", RUST | PURE),
    ("option", RUST | PURE),
    ("option_env", RUST_MACRO),
    ("os", RUST),
    ("panic", RUST | PURE),
    ("pat", RUST),
    ("path", WINDJAMMER | RUST),
    ("pin", RUST | PURE),
    ("platform", WINDJAMMER),
    ("prelude", RUST | PURE),
    ("primitive", RUST | PURE),
    ("print", RUST_MACRO),
    ("println", RUST_MACRO),
    ("process", WINDJAMMER | RUST),
    ("profiling", WINDJAMMER),
    ("property", WINDJAMMER),
    ("ptr", RUST | PURE),
    ("random", WINDJAMMER | RUST),
    ("range", RUST | PURE),
    ("rc", RUST | PURE),
    ("regex", WINDJAMMER),
    ("regex_mod", WINDJAMMER),
    ("result", RUST | PURE),
    ("runtime", WINDJAMMER),
    ("rust_core", WINDJAMMER),
    ("setup_teardown", WINDJAMMER),
    ("simd", RUST),
    ("slice", RUST | PURE),
    ("storage", WINDJAMMER),
    ("str", RUST | PURE),
    ("string", RUST | PURE),
    ("stringify", RUST_MACRO),
    ("strings", WINDJAMMER),
    ("subprocess", WINDJAMMER),
    ("sync", WINDJAMMER | RUST | PURE),
    ("task", WINDJAMMER | RUST | PURE),
    ("test", WINDJAMMER),
    ("test_output", WINDJAMMER),
    ("test_simple", WINDJAMMER),
    ("thread", WINDJAMMER | RUST | PURE),
    ("thread_local", RUST_MACRO),
    ("time", WINDJAMMER | RUST),
    ("timeout", WINDJAMMER),
    ("todo", RUST_MACRO),
    ("u128", RUST | PURE),
    ("u16", RUST | PURE),
    ("u32", RUST | PURE),
    ("u64", RUST | PURE),
    ("u8", RUST | PURE),
    ("unimplemented", RUST_MACRO),
    ("unreachable", RUST_MACRO),
    ("unsafe_binder", RUST),
    ("url", WINDJAMMER),
    ("usize", RUST | PURE),
    ("uuid", WINDJAMMER),
    ("vec", RUST | PURE),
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

/// Is `std::<name>` a Rust `std` module that reaches nothing a grant governs (`kind::PURE`)?
pub fn is_pure(name: &str) -> bool {
    lookup(name).is_some_and(|k| k & PURE != 0)
}

/// Is `std::<name>` a module of Rust's `std`?
pub fn is_rust(name: &str) -> bool {
    lookup(name).is_some_and(|k| k & RUST != 0)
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
        assert!(MODULES.iter().all(|(_, k)| k & PURE == 0 || k & RUST != 0), "only a Rust std module can be PURE");
        for m in ["fs", "io", "net", "os", "process", "env", "time", "path"] {
            assert!(is_rust(m) && !is_pure(m), "{m} reaches what a grant governs");
        }
        for m in ["fs", "strings", "fmt", "cap", "println", "caps"] {
            assert!(exists(m), "{m}");
        }
        assert!(!exists("no_such_std_module"));
    }
}
