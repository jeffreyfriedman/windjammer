//! Windjammerscript: the Windjammer interpreter (`wj run --interpret`, `wj test --interpret`, `wj repl`).
//!
//! See `MODULE.md` for the architecture and `docs/INTERPRETER.md` for status and design.

mod analysis;
pub mod builtins;
pub mod caps;
// The `durable fn` journal is one source shared with `windjammer-runtime`: see crates/windjammer-runtime/src/durable_core/mod.rs.
#[path = "../../crates/windjammer-runtime/src/durable_core/mod.rs"]
pub mod durable_core;
mod host_api;
mod test_api;
// Raw sockets (ADR-0032): one source shared with `windjammer-runtime` (crates/windjammer-runtime/src/net_core/mod.rs).
#[path = "../../crates/windjammer-runtime/src/net_core/mod.rs"]
pub(crate) mod net_core;
// `std::csv`: one source shared with `windjammer-runtime` (crates/windjammer-runtime/src/csv_core/mod.rs).
#[path = "../../crates/windjammer-runtime/src/csv_core/mod.rs"]
pub(crate) mod csv_core;
// `std::strings`: one source shared with `windjammer-runtime` (crates/windjammer-runtime/src/strings_core.rs).
#[path = "../../crates/windjammer-runtime/src/strings_core.rs"]
pub(crate) mod strings_core;
// The path text functions of `std::fs`, shared the same way (crates/windjammer-runtime/src/path_core.rs).
#[path = "../../crates/windjammer-runtime/src/path_core.rs"]
pub(crate) mod path_core;
// `std::regex` and `std::json`, shared the same way (crates/windjammer-runtime/src/regex_core.rs and json_core.rs).
#[path = "../../crates/windjammer-runtime/src/regex_core.rs"]
pub(crate) mod regex_core;
#[path = "../../crates/windjammer-runtime/src/json_core.rs"]
pub(crate) mod json_core;
// The text of a `std::log` line with context, shared the same way (crates/windjammer-runtime/src/log_core.rs).
#[path = "../../crates/windjammer-runtime/src/log_core.rs"]
pub(crate) mod log_core;
// The `std::random` functions that build a value from a generator, shared the same way
// (crates/windjammer-runtime/src/random_core.rs).
#[path = "../../crates/windjammer-runtime/src/random_core.rs"]
pub(crate) mod random_core;
// The checked `clamp` of `std::math`, which owns the panic message, shared the same way
// (crates/windjammer-runtime/src/math_core.rs).
#[path = "../../crates/windjammer-runtime/src/math_core.rs"]
pub(crate) mod math_core;
pub mod debugger;
pub mod durable_rt;
pub mod limits;
pub mod mcp_host;
pub mod effect_port;
mod c_library;
mod call;
mod coerce;
mod contracts;
pub mod crate_host;
pub mod compiled_facts;
pub mod parse_share;
mod defaults;
pub mod deps;
pub mod engine;
pub mod error;
mod eval_expr;
mod eval_stmt;
pub mod features;
pub mod error_report;
mod failure_locals;
mod fasthash;
mod format;
mod from_impls;
mod generics;
mod heap;
pub mod host_bridge;
mod hot;
mod intrinsics;
pub mod int;
mod kmap;
mod iter;
mod scalar_pipe;
mod locks;
mod moves;
mod native;
pub mod loader;
mod ops;
mod pattern;
mod place;
pub mod preflight;
pub mod project;
mod register;
mod resolved;
pub mod repl;
pub mod source_scan;
pub mod runner;
#[cfg(not(target_arch = "wasm32"))]
pub mod test_watchdog;
mod sched;
mod virtual_cwd;
mod scope;
mod slicing;
mod type_keys;
mod u128ops;
pub mod value;
pub mod vecbody;

pub use engine::Interpreter;
pub use error::{ErrorKind, RuntimeError};
pub use value::Value;
