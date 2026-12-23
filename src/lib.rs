// Allow recursive functions that use self only for recursion
// This is common in AST traversal code
#![allow(clippy::only_used_in_recursion)]
// Pre-existing clippy issues inherited from main — fix incrementally
#![allow(clippy::too_many_arguments)]
#![allow(clippy::if_same_then_else)]
#![allow(clippy::redundant_locals)]
#![allow(dead_code)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::for_kv_map)]
#![allow(clippy::format_in_format_args)]
#![allow(clippy::nonminimal_bool)]
#![allow(clippy::collapsible_match)]

use clap::ValueEnum;

pub mod agent_index;
pub mod analyzer;
pub mod git; // the one place a git child process is built (verbatim Windows paths)
pub mod platform; // The one module that branches on the OS (docs/design/platform-boundary.md)
pub mod auto_clone;
pub mod auto_fix;
pub mod cargo_toml;
pub mod check;
#[cfg(feature = "cli")]
pub mod reduce; // `wj reduce`: automatic test-case reducer
pub mod diagnostics;
pub mod codegen;
pub mod component_analyzer;
pub mod compiler_config;
pub mod config;
pub mod debug_env;
pub mod narration;
pub mod doctest; // ADR-0018 fenced examples and doctests
pub mod error;
pub mod error_codes;
pub mod errors;
pub mod ffi;
pub mod formatter;
pub mod fuzzy_matcher;
pub mod ide_analysis;
pub mod inference;
pub mod interpreter;
pub mod intrinsics;
pub mod ir;
pub mod lexer;
pub mod linter;
pub mod quiet_panics; // panic-probing callers: silence this thread's panic message, never the process-wide hook
pub mod program_analysis; // one analysis of a program shared by the consumers of a `wj check` run
pub mod mem_report; // `wj build --mem-report`: RSS per pipeline phase
pub mod metadata;
pub mod module_system;
pub mod optimizer;
pub mod package;
pub mod parser;
pub mod parser_impl;
pub mod project_paths;
pub mod resolve;
pub mod source_map;
pub mod embedded_assets;
pub mod stdlib_scanner;
pub mod stdlib_surface; // ADR-0018 declarative std surface tables
#[cfg(feature = "highlighting")]
pub mod syntax_highlighter;
#[cfg(not(feature = "highlighting"))]
pub mod syntax_highlighter_stub;
#[cfg(not(feature = "highlighting"))]
pub use syntax_highlighter_stub as syntax_highlighter;
pub mod compiler;
pub mod compiler_database;
pub mod decorator_registry;
pub mod ejector;
pub mod error_mapper;
pub mod toolchain; // identity, pin, stale warning, doctor, install-dev
pub mod test_utils;
pub mod type_classification;
pub mod type_display;
pub mod type_inference;
pub mod typing;
pub mod type_registry;
pub mod wjsl;

// CLI-related modules (required for wj binary)
pub mod build_utils;
pub mod cargo_cache; // Shared Cargo target dir outside repos
pub mod cargo_integration; // Cargo build system integration
#[cfg(feature = "cli")]
pub mod cli;
#[cfg(feature = "cli")]
pub mod cli_execution; // CLI execution (run, interpret, REPL)
#[cfg(feature = "cli")]
mod compilation_error_handling;
#[cfg(feature = "cli")]
pub mod error_catalog;
#[cfg(feature = "cli")]
pub mod error_handling; // Error handling and linting
#[cfg(feature = "cli")]
pub mod error_statistics;
#[cfg(feature = "cli")]
mod file_compilation_pipeline;
#[cfg(feature = "cli")]
pub mod file_compiler; // Single-file compilation
#[cfg(feature = "cli")]
mod output_generation;
#[cfg(feature = "cli")]
pub mod plugin;
pub mod rust_integration_tests;
pub mod test_module_gate;
#[cfg(feature = "cli")]
pub mod test_runner;

/// Build a Windjammer project - compiles .wj files to Rust.
/// Used by integration tests and CLI.
pub use compiler::{build_project, build_project_ext, build_project_with_config};

pub use rust_integration_tests::sync_rust_integration_tests;

// CLI exports (used by cli/build.rs, cli/test.rs, wj binary)
#[cfg(feature = "cli")]
pub use build_utils::{generate_mod_file, strip_main_functions};
#[cfg(feature = "cli")]
pub use test_runner::{run_tests, run_tests_with_options, TestRunOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompilationTarget {
    /// Native Rust binary
    Rust,
    /// Go source code (experimental)
    Go,
    /// WebAssembly
    Wasm,
    /// Node.js native modules (future)
    Node,
    /// Python FFI via PyO3 (future)
    Python,
    /// C FFI (future)
    C,
}
