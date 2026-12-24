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
    ("csv_core", WINDJAMMER | INTERNAL),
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
    ("durable_core", INTERNAL),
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
    ("json_core", WINDJAMMER | INTERNAL),
    ("jwt", WINDJAMMER),
    ("line", RUST_MACRO),
    ("log", WINDJAMMER),
    ("log_core", WINDJAMMER | INTERNAL),
    ("log_mod", WINDJAMMER),
    ("map", WINDJAMMER),
    ("marker", WINDJAMMER | RUST | PURE),
    ("matches", RUST_MACRO),
    ("math", WINDJAMMER),
    ("math_core", WINDJAMMER | INTERNAL),
    ("mcp", WINDJAMMER),
    ("mem", RUST | PURE),
    ("mime", WINDJAMMER),
    ("mock", WINDJAMMER),
    ("mock_function", WINDJAMMER),
    ("mock_interface", WINDJAMMER),
    ("module_path", RUST_MACRO),
    ("net", WINDJAMMER | RUST),
    ("net_core", INTERNAL),
    ("num", RUST | PURE),
    ("ops", RUST | PURE),
    ("option", RUST | PURE),
    ("option_env", RUST_MACRO),
    ("os", RUST),
    ("panic", RUST | PURE),
    ("pat", RUST),
    ("path", WINDJAMMER | RUST),
    ("path_core", WINDJAMMER | INTERNAL),
    ("pin", RUST | PURE),
    ("platform", WINDJAMMER),
    ("platform_core", WINDJAMMER | INTERNAL),
    ("prelude", RUST | PURE),
    ("primitive", RUST | PURE),
    ("print", RUST_MACRO),
    ("println", RUST_MACRO),
    ("process", WINDJAMMER | RUST),
    ("profiling", WINDJAMMER),
    ("property", WINDJAMMER),
    ("ptr", RUST | PURE),
    ("random", WINDJAMMER | RUST),
    ("random_core", WINDJAMMER | INTERNAL),
    ("range", RUST | PURE),
    ("rc", RUST | PURE),
    ("regex", WINDJAMMER),
    ("regex_core", WINDJAMMER | INTERNAL),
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
    ("strings_core", WINDJAMMER | INTERNAL),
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

/// The types and constants a std module declares where its item table (`std_functions::STD_ITEMS`) does not cover it: the
/// module has no runtime file whose exports can all be read (`net`, `time`), or it declares none (`async`). Together with the
/// function table this is every name `check::std_calls` accepts under such a module, so the decision is a lookup and never
/// a guess from how a name is spelled. Each module's names are sorted; a type with calls that carry authority
/// (`TcpStream::connect`) is also a row of the effect table, which the grant checks. `io` has no `std/` file, so no function
/// table either: its row is the functions the runtime module exports, which take a handle or use the console.
const TYPES: &[(&str, &[&str])] = &[
    ("async", &[]),
    ("compute", &["Future"]),
    ("dialog", &["DialogResult"]),
    (
        "io",
        &[
            "buf_reader",
            "buf_writer",
            "eprint",
            "eprintln",
            "flush",
            "is_terminal",
            "print",
            "println",
            "read_all",
            "read_line",
            "read_lines",
            "read_to_string",
            "stderr",
            "stdin",
            "stdout",
            "write_all",
            "write_str",
        ],
    ),
    ("mcp", &[]),
    (
        "net",
        &[
            "AddrParseError",
            "HttpMethod",
            "IpAddr",
            "Ipv4Addr",
            "Ipv6Addr",
            "NetResult",
            "Request",
            "Response",
            "Server",
            "ServerRequest",
            "ServerResponse",
            "Shutdown",
            "SocketAddr",
            "TcpListener",
            "TcpStream",
            "ToSocketAddrs",
            "UdpSocket",
            "WebSocket",
        ],
    ),
    ("storage", &["StorageBackend", "StorageResult"]),
    ("time", &["DateTime", "Duration", "Instant", "SystemTime", "SystemTimeError", "UNIX_EPOCH"]),
];

/// The declared types of `std::<module>` (`TYPES`), or `None` when the module is not in the table.
pub fn types(module: &str) -> Option<&'static [&'static str]> {
    TYPES.iter().find(|(m, _)| *m == module).map(|(_, ts)| *ts)
}

/// Whether `std::<module>` declares the type or constant `name` in `TYPES`.
pub fn declares_type(module: &str, name: &str) -> bool {
    types(module).is_some_and(|ts| ts.contains(&name))
}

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

/// The modules internal to the runtime: the capability gate (`caps`, `caps_core`) and the bodies that run behind it
/// (`net_core`, `durable_core`, `platform_core`), which check nothing themselves; and the bodies that both engines share
/// (`strings_core` behind `std::strings`, `csv_core` behind `std::csv`).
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
        assert_eq!(internal().collect::<Vec<_>>(), vec!["caps", "caps_core", "csv_core", "durable_core", "json_core", "log_core", "math_core", "net_core", "path_core", "platform_core", "random_core", "regex_core", "strings_core"]);
    }

    #[test]
    fn types_are_declared_for_every_module_with_functions_and_no_item_table() {
        use crate::stdlib_surface::std_functions;
        assert!(TYPES.windows(2).all(|w| w[0].0 < w[1].0), "TYPES sorted by module");
        for (m, ts) in TYPES {
            assert!(ts.windows(2).all(|w| w[0] < w[1]), "{m}: sorted and unique");
            assert!(std_functions::items(m).is_none(), "{m} has an item table: declare its types there, not twice");
            assert!(exists(m) && !is_pure(m), "{m}");
        }
        for m in std_functions::STD_FUNCTIONS.iter().map(|(m, _)| *m).filter(|m| !is_pure(m)) {
            assert!(
                std_functions::items(m).is_some() || types(m).is_some(),
                "{m}: a module with functions declares its items (STD_ITEMS) or its types (TYPES): `check::std_calls` decides from the tables"
            );
        }
        // every type that carries authority is declared by the module it belongs to
        assert!(declares_type("net", "TcpStream") && declares_type("time", "Instant") && declares_type("time", "SystemTime"));
        assert!(!declares_type("time", "TcpStream") && !declares_type("net", "Instant"));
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
