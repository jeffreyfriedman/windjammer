//! Command dispatch for the legacy `windjammer` binary.

use crate::build_utils;
use crate::cargo_integration;
use crate::cli_execution;
use crate::error_handling;
use crate::lexer;
use crate::parser;
use crate::test_runner;

use crate::cli_args::{Cli, Commands};
use crate::cli_project_build::find_wj_files;
use anyhow::Result;
use clap::Parser;
use colored::*;
use std::path::Path;

/// Main CLI entry point (called from bin/wj.rs after plugin discovery)
#[allow(dead_code)]
pub fn run_main_cli() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Build {
            path,
            output,
            target,
            check,
            raw_errors,
            library,
            module_file,
            no_lint,
        } => {
            crate::cli_project_build::build_project(&path, &output, target, !no_lint)?;

            // Generate mod.rs if requested
            if module_file {
                build_utils::generate_mod_file(&output)?;
            }

            // Strip main() functions if library mode
            if library {
                build_utils::strip_main_functions(&output)?;
            }

            if check {
                cargo_integration::check_with_cargo(&output, raw_errors)?;
            }
        }
        Commands::Check {
            path,
            output,
            target,
            raw_errors,
        } => {
            crate::cli_project_build::build_project(&path, &output, target, true)?;
            cargo_integration::check_with_cargo(&output, raw_errors)?;
        }
        Commands::Lint {
            path,
            max_function_length,
            max_file_length,
            max_complexity,
            no_unused,
            no_style,
            errors_only,
            json,
            fix,
        } => {
            error_handling::lint_project(
                &path,
                max_function_length,
                max_file_length,
                max_complexity,
                !no_unused,
                !no_style,
                errors_only,
                json,
                fix,
            )?;
        }
        Commands::Run {
            file,
            target,
            interpret,
            args,
        } => {
            if interpret {
                cli_execution::interpret_file(&file)?;
            } else {
                cli_execution::run_file(&file, target, &args)?;
            }
        }
        Commands::Repl {} => {
            cli_execution::run_repl()?;
        }
        Commands::Test {
            path,
            filter,
            nocapture,
            parallel,
            json,
        } => {
            test_runner::run_tests(
                path.as_deref(),
                filter.as_deref(),
                nocapture,
                parallel,
                json,
            )?;
        }
    }

    Ok(())
}

#[allow(dead_code)]
fn check_project(path: &Path) -> Result<()> {
    crate::nprintln!(
        "{} Windjammer project: {:?}",
        "Checking".cyan().bold(),
        path
    );

    let wj_files = find_wj_files(path)?;

    if wj_files.is_empty() {
        crate::nprintln!("{} No .wj files found", "Warning:".yellow().bold());
        return Ok(());
    }

    crate::nprintln!("Found {} file(s) to check", wj_files.len());

    // For now, just parse all files to check for syntax errors
    let mut has_errors = false;

    for file in &wj_files {
        let file_name = file.file_name().unwrap().to_str().unwrap();
        crate::nprint!("  Checking {:?}... ", file_name);

        let source = std::fs::read_to_string(file)?;
        let mut lexer = lexer::Lexer::new(&source);
        let tokens = lexer.tokenize_with_locations();
        let mut parser = parser::Parser::new(tokens);

        match parser.parse() {
            Ok(_) => crate::nprintln!("{}", "✓".green()),
            Err(e) => {
                crate::nprintln!("{}", "✗".red());
                crate::nprintln!("    Error: {}", e);
                has_errors = true;
            }
        }
    }

    if !has_errors {
        crate::nprintln!(
            "\n{} All files passed syntax check!",
            "Success!".green().bold()
        );
    } else {
        crate::nprintln!("\n{} Some files have errors", "Error:".red().bold());
    }

    Ok(())
}

#[allow(dead_code)]
fn check_file(file_path: &Path) -> Result<()> {
    let source = std::fs::read_to_string(file_path)?;

    let mut lexer = lexer::Lexer::new(&source);
    let tokens = lexer.tokenize_with_locations();

    let mut parser = parser::Parser::new(tokens);
    let _program = parser
        .parse()
        .map_err(|e| anyhow::anyhow!("Parse error: {}", e))?;

    Ok(())
}

