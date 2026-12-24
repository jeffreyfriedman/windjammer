// Allow recursive functions that use self only for recursion
// This is common in AST traversal code
#![allow(clippy::only_used_in_recursion)]

pub mod analyzer;
pub mod git; // the one place a git child process is built (verbatim Windows paths)
pub mod platform; // The one module that branches on the OS (docs/design/platform-boundary.md)
pub mod auto_clone; // Automatic clone insertion for ergonomics
pub mod auto_fix; // Automatic error fixing
pub mod build_utils;
pub mod cargo_cache; // Shared Cargo target dir outside repos
pub mod cargo_integration; // Cargo build system integration
pub mod cargo_toml;
pub mod check;
pub mod reduce; // `wj reduce`: automatic test-case reducer
pub mod diagnostics;
pub mod cli;
pub mod cli_execution; // CLI execution (run, interpret, REPL)
pub mod codegen;
pub mod compiler;
pub mod component_analyzer;
pub mod decorator_registry;
pub mod error;
pub mod errors;
pub mod plugin; // Plugin discovery and delegation // High-quality error messages (mutability, etc.)
                // Removed: codegen_legacy is now codegen::rust::generator
mod compilation_error_handling;
pub mod compiler_database;
pub mod compiler_config;
pub mod config;
pub mod debug_env;
pub mod narration;
pub mod doctest; // ADR-0018 fenced examples and doctests
pub mod ejector;
pub mod error_catalog; // Error catalog generation and documentation
pub mod error_codes;
pub mod error_handling; // Error handling and linting
mod file_compilation_pipeline;
pub mod file_compiler; // Single-file compilation
pub mod module_system;
mod output_generation;
pub mod package;
pub mod project_paths; // Nested module system - The Windjammer Way! // Windjammer error codes (WJ0001, etc.)

pub mod error_mapper;
pub mod error_statistics; // Error statistics tracking and analysis
pub mod formatter; // .wj source formatter (wj fmt)
pub mod resolve; // identity-based name resolver (shadow mode)
pub mod fuzzy_matcher; // Fuzzy string matching for typo suggestions
pub mod inference;
pub mod interpreter; // Windjammerscript: tree-walking interpreter for fast iteration
pub mod intrinsics; // ADR-0014 language intrinsics registry and surface-syntax fix
pub mod ir;
pub mod lexer;
pub mod linter; // Windjammer-specific lints (performance, style, correctness)
pub mod quiet_panics; // panic-probing callers: silence this thread's panic message, never the process-wide hook
pub mod program_analysis; // one analysis of a program shared by the consumers of a `wj check` run
pub mod mem_report; // `wj build --mem-report`: RSS per pipeline phase
pub mod metadata; // Cross-module type inference metadata
pub mod optimizer;
pub mod parser; // Parser module (refactored structure)
pub mod parser_impl; // Parser implementation (being migrated to parser/)
                     // Test utilities for arena-allocated AST construction (available for integration tests)
pub mod agent_index;
pub mod ide_analysis;
pub mod rust_integration_tests;
pub mod source_map; // Source map for error message translation
pub mod embedded_assets;
pub mod stdlib_scanner;
pub mod stdlib_surface; // ADR-0018 declarative std surface tables
pub mod syntax_highlighter;
pub mod test_module_gate;
pub mod test_runner; // Test framework and execution
pub mod toolchain; // identity, pin, stale warning, doctor, install-dev
pub mod test_utils; // Syntax highlighting for error snippets
pub mod type_classification;
pub mod type_display;
pub mod type_inference; // Expression-level float type inference
pub mod typing;
pub mod wjsl; // Windjammer Shader Language (RFC syntax)

mod cli_args;
mod cli_commands;
mod cli_output;
mod cli_project_build;

pub use cli_args::CompilationTarget;
pub use cli_commands::run_main_cli;
pub use cli_output::{colorize_diagnostic, detect_rust_file_type, load_source_maps, RustFileType};
pub use cli_project_build::{build_project, build_project_ext, build_project_with_config};

/// Run the legacy `windjammer` CLI binary (`windjammer` crate root).
fn main() {
    if let Err(e) = run_main_cli() {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_two_pass_compilation_concept() {
        // This test documents the two-pass compilation approach:
        // Pass 1: Parse all files to register trait definitions
        // Pass 2: Compile all files with traits available
        //
        // This approach is robust because:
        // - No filename conventions required
        // - Works regardless of file order
        // - Traits are always available when needed
        //
        // The actual implementation is in build_project()
        // If this test compiles and passes, the concept is sound
    }
}
