//! Centralized test utilities for Windjammer compiler tests.
//!
//! Include in your test crate with a path relative to `tests/common/`:
//! ```rust
//! // From tests/<suite>/foo_test.rs:
//! #[path = "../common/test_utils.rs"]
//! mod test_utils;
//! use test_utils::*;
//!
//! // From tests/codegen/<backend>/foo_test.rs:
//! #[path = "../../common/test_utils.rs"]
//! mod test_utils;
//! ```
//!
//! Provides common compilation helpers that properly isolate temp directories,
//! eliminating race conditions in parallel test execution.
#![allow(dead_code)]

#[path = "capped.rs"]
mod capped;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use windjammer::compiler::build_project;
use windjammer::CompilationTarget;

/// Default timeout for subprocess calls (cargo check, cargo build, cargo test).
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(180);

/// Run a `Command` with a timeout. Kills the child and returns an error if the
/// deadline is exceeded. This prevents the test suite from hanging indefinitely
/// when a cargo subprocess gets stuck on a lock file or compilation loop.
fn run_with_timeout(mut cmd: Command, timeout: Duration) -> std::io::Result<Output> {
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(_status) => return child.wait_with_output(),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("subprocess timed out after {}s", timeout.as_secs()),
                    ));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

/// Serializes cargo invocations so parallel test threads don't fight over
/// the shared target directory's lock file.
static CARGO_LOCK: Mutex<()> = Mutex::new(());

/// Serializes `wj build` subprocesses — concurrent compiler runs share process-global
/// state (e.g. current_exe identity reads) and can false-trigger stale-output checks.
static WJ_BUILD_LOCK: Mutex<()> = Mutex::new(());

/// Run the `wj` CLI with args, serialized across test threads.
pub fn run_wj_command<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let _guard = WJ_BUILD_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    run_with_timeout(
        {
            let mut cmd = Command::new(wj_binary());
            cmd.args(args);
            capped::capped(&mut cmd);
            cmd
        },
        SUBPROCESS_TIMEOUT,
    )
    .expect("run wj")
}

/// Shared target directory for integration tests that spawn `cargo`.
/// Caching deps here avoids recompiling `windjammer-runtime`, `serde`, etc.
/// from scratch in every fresh temp directory.
fn shared_cargo_target_dir() -> PathBuf {
    windjammer::cargo_cache::verify_target_dir()
}

/// Type-check generated Rust code via `cargo check` with a shared dependency cache.
///
/// The `build_dir` must contain a `Cargo.toml` (the Windjammer compiler generates one
/// when `--no-cargo` is NOT passed, or the test can write one manually).
///
/// Panics with the compiler's stderr on failure.
pub fn cargo_check_generated(build_dir: &Path) {
    let _guard = CARGO_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let shared_target = shared_cargo_target_dir();

    let mut cmd = Command::new("cargo");
    cmd.current_dir(build_dir)
        .env("CARGO_TARGET_DIR", &shared_target)
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .args(["check", "--quiet"]);
    capped::capped(&mut cmd);

    let output = run_with_timeout(cmd, SUBPROCESS_TIMEOUT)
        .unwrap_or_else(|e| panic!("cargo check failed to run: {}", e));

    assert!(
        output.status.success(),
        "cargo check failed in {}.\nstderr:\n{}",
        build_dir.display(),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// Full `cargo build` of generated Rust code with a shared dependency cache.
///
/// Use when the test needs to **run** the resulting binary (e.g. `voxel_octree_test`).
/// Returns the shared target directory so callers can find the binary at
/// `<returned_path>/debug/<crate_name>`.
pub fn cargo_build_generated(build_dir: &Path) -> PathBuf {
    let _guard = CARGO_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let shared_target = shared_cargo_target_dir();

    let mut cmd = Command::new("cargo");
    cmd.current_dir(build_dir)
        .env("CARGO_TARGET_DIR", &shared_target)
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .args(["build", "--quiet"]);
    capped::capped(&mut cmd);

    let output = run_with_timeout(cmd, SUBPROCESS_TIMEOUT)
        .unwrap_or_else(|e| panic!("cargo build failed to run: {}", e));

    assert!(
        output.status.success(),
        "cargo build failed in {}.\nstderr:\n{}",
        build_dir.display(),
        String::from_utf8_lossy(&output.stderr),
    );

    shared_target
}

// =============================================================================
// Single-file compilation (library API — fast, no subprocess)
// =============================================================================

/// Compile a single `.wj` source string to Rust and return the generated code.
/// Panics if compilation fails.
pub fn compile_single(source: &str) -> String {
    compile_single_result(source).unwrap_or_else(|e| panic!("Compilation failed:\n{}", e))
}

/// Compile a single `.wj` source string to Rust, returning Result.
pub fn compile_single_result(source: &str) -> Result<String, String> {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    build_project(&wj_file, &out_dir, CompilationTarget::Rust, false).map_err(|e| e.to_string())?;

    fs::read_to_string(out_dir.join("test.rs"))
        .map_err(|e| format!("Failed to read generated file: {}", e))
}

/// Compile with a pre-populated signature registry (cross-file / collision tests).
pub fn compile_with_external_sigs(
    source: &str,
    external_sigs: &windjammer::analyzer::SignatureRegistry,
) -> String {
    use windjammer::analyzer::Analyzer;
    use windjammer::codegen::rust::CodeGenerator;
    use windjammer::lexer::Lexer;
    use windjammer::parser::Parser;

    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().unwrap()));
    let mut analyzer = Analyzer::new();
    let (analyzed_fns, registry, _) = analyzer
        .analyze_program_with_global_signatures(program, external_sigs)
        .unwrap();
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(std::sync::Arc::new(external_sigs.clone()));
    codegen.generate_program(program, &analyzed_fns)
}

/// Compile a single `.wj` source string and return (generated_rust, success).
/// Does NOT panic on compilation failure — returns empty string with success=false.
pub fn compile_single_check(source: &str) -> (String, bool) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let success = build_project(&wj_file, &out_dir, CompilationTarget::Rust, false).is_ok();

    let generated = fs::read_to_string(out_dir.join("test.rs")).unwrap_or_default();
    (generated, success)
}

/// Stdlib wiring gate for adoption repros.
///
/// Substring-only checks false-green when codegen emits
/// `compile_error!("missing boundary signature for …")` plus a bare
/// `yaml::to_json` / `jwt::sign_hs256` call — transpile succeeds, rustc never links.
///
/// This helper requires:
/// 1. Transpile success
/// 2. No fail-closed `compile_error!` / missing boundary signature
/// 3. Each `required_runtime_needles` substring present (prefer `windjammer_runtime::…`)
/// 4. `cargo check` of the generated crate against `windjammer-runtime`
pub fn assert_stdlib_runtime_links(source: &str, required_runtime_needles: &[&str]) -> String {
    assert_stdlib_runtime_links_impl(source, required_runtime_needles, false)
}

/// Like [`assert_stdlib_runtime_links`], but passes when **any** needle matches
/// (useful when runtime export names vary, e.g. `utc_now` vs `now`).
pub fn assert_stdlib_runtime_links_any(source: &str, needles: &[&str]) -> String {
    assert_stdlib_runtime_links_impl(source, needles, true)
}

fn assert_stdlib_runtime_links_impl(
    source: &str,
    runtime_needles: &[&str],
    any_needle: bool,
) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    build_project(&wj_file, &out_dir, CompilationTarget::Rust, false).unwrap_or_else(|e| {
        panic!("stdlib transpile failed:\n{e}");
    });

    let generated = fs::read_to_string(out_dir.join("test.rs")).unwrap_or_else(|_| {
        fs::read_to_string(out_dir.join("main.rs")).unwrap_or_default()
    });

    assert!(
        !generated.contains("compile_error!")
            && !generated.contains("missing boundary signature"),
        "stdlib must not emit fail-closed compile_error!, got:\n{generated}"
    );

    if !runtime_needles.is_empty() {
        if any_needle {
            assert!(
                runtime_needles
                    .iter()
                    .any(|needle| generated.contains(*needle)),
                "stdlib wiring must emit one of {:?}, got:\n{generated}",
                runtime_needles
            );
        } else {
            for needle in runtime_needles {
                assert!(
                    generated.contains(*needle),
                    "stdlib wiring must emit `{needle}`, got:\n{generated}"
                );
            }
        }
    }

    assert!(
        out_dir.join("Cargo.toml").exists(),
        "expected generated Cargo.toml for cargo check in {}",
        out_dir.display()
    );
    cargo_check_generated(&out_dir);
    generated
}

// =============================================================================
// Single-file compilation (CLI — subprocess, tests CLI behavior)
// =============================================================================

/// Compile using the `wj` binary (CLI) and return (success, stdout, stderr).
pub fn compile_via_cli(source: &str) -> (bool, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            wj_file.to_str().unwrap(),
            "--output",
            out_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (output.status.success(), stdout, stderr)
}

/// Compile using the `wj` binary and return (exit_code, stdout, stderr).
pub fn compile_via_cli_exit(source: &str) -> (i32, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            wj_file.to_str().unwrap(),
            "--output",
            out_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (exit_code, stdout, stderr)
}

/// Compile using the `wj` binary and return the generated Rust code.
/// Returns (generated_rust, success).
pub fn compile_via_cli_read(source: &str) -> (String, bool) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            wj_file.to_str().unwrap(),
            "--output",
            out_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let generated = fs::read_to_string(out_dir.join("test.rs")).unwrap_or_default();
    (generated, output.status.success())
}

/// Compile via CLI and return (generated_rust, stderr).
/// Panics if compilation fails. Use when you need both generated code and warnings.
pub fn compile_via_cli_with_stderr(source: &str) -> (String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            wj_file.to_str().unwrap(),
            "--output",
            out_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let generated = fs::read_to_string(out_dir.join("test.rs")).unwrap_or_else(|_| {
        panic!(
            "Failed to read generated file. Compiler stderr:\n{}",
            stderr
        )
    });

    (generated, stderr)
}

/// Compile via CLI and return (generated_rust, stdout, stderr).
/// Returns empty generated code if compilation fails.
pub fn compile_via_cli_full(source: &str) -> (String, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join("test.wj");
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            wj_file.to_str().unwrap(),
            "--output",
            out_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let generated = fs::read_to_string(out_dir.join("test.rs")).unwrap_or_default();
    (generated, stdout, stderr)
}

// =============================================================================
// Named-file compilation
// =============================================================================

/// Compile a named `.wj` file (useful when testing specific filename handling).
pub fn compile_named(source: &str, filename: &str) -> String {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join(filename);
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    build_project(&wj_file, &out_dir, CompilationTarget::Rust, false)
        .unwrap_or_else(|e| panic!("Compilation of {} failed:\n{}", filename, e));

    let rs_name = filename.replace(".wj", ".rs");
    fs::read_to_string(out_dir.join(&rs_name))
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", rs_name, e))
}

/// Compile a named `.wj` file and return (generated_rust, success).
pub fn compile_named_check(source: &str, filename: &str) -> (String, bool) {
    let tmp = TempDir::new().expect("tempdir");
    let wj_file = tmp.path().join(filename);
    fs::write(&wj_file, source).unwrap();
    let out_dir = tmp.path().join("build");

    let success = build_project(&wj_file, &out_dir, CompilationTarget::Rust, false).is_ok();

    let rs_name = filename.replace(".wj", ".rs");
    let generated = fs::read_to_string(out_dir.join(&rs_name)).unwrap_or_default();
    (generated, success)
}

// =============================================================================
// Multi-file project compilation
// =============================================================================

/// Create a temporary project directory with source files and return (TempDir, project_path).
/// The TempDir must be kept alive for the duration of the test.
pub fn create_temp_project(files: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let project = tmp.path().to_path_buf();

    for (name, content) in files {
        let path = project.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    (tmp, project)
}

/// Compile a multi-file project and return a map of filename → generated Rust code.
/// Panics if compilation fails.
pub fn compile_project(files: &[(&str, &str)]) -> HashMap<String, String> {
    compile_project_result(files).unwrap_or_else(|e| panic!("Project compilation failed:\n{}", e))
}

/// Compile a multi-file project, returning Result with map of filename → generated code.
pub fn compile_project_result(files: &[(&str, &str)]) -> Result<HashMap<String, String>, String> {
    let tmp = TempDir::new().expect("tempdir");
    let src_dir = tmp.path().join("src");
    let out_dir = tmp.path().join("build");
    fs::create_dir_all(&src_dir).unwrap();

    for (name, content) in files {
        let path = src_dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    build_project(&src_dir, &out_dir, CompilationTarget::Rust, false).map_err(|e| e.to_string())?;

    let mut results = HashMap::new();
    for (name, _) in files {
        let rs_name = name.replace(".wj", ".rs");
        if let Ok(content) = fs::read_to_string(out_dir.join(&rs_name)) {
            results.insert(rs_name, content);
        }
    }
    Ok(results)
}

/// Compile a multi-file project using directory-based compilation.
/// Returns (HashMap of filename→code, success).
pub fn compile_project_dir(files: &[(&str, &str)]) -> (HashMap<String, String>, bool) {
    let tmp = TempDir::new().expect("tempdir");
    let src_dir = tmp.path().join("src");
    let out_dir = tmp.path().join("build");
    fs::create_dir_all(&src_dir).unwrap();

    for (name, content) in files {
        let path = src_dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args([
            "build",
            "--output",
            out_dir.to_str().unwrap(),
            src_dir.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("Failed to run wj binary");

    let mut results = HashMap::new();
    if output.status.success() {
        for (name, _) in files {
            let rs_name = name.replace(".wj", ".rs");
            if let Ok(content) = fs::read_to_string(out_dir.join(&rs_name)) {
                results.insert(rs_name, content);
            }
        }
    }
    (results, output.status.success())
}

// =============================================================================
// Verification helpers
// =============================================================================

/// Verify generated Rust code compiles with rustc (type-checking only, no binary output).
pub fn verify_rust_compiles(rust_code: &str) -> Result<(), String> {
    let tmp = TempDir::new().expect("tempdir");
    let rs_file = tmp.path().join("verify.rs");
    fs::write(&rs_file, rust_code).unwrap();

    let output = Command::new("rustc")
        .current_dir(tmp.path()) // never inherit the process directory (another test's deleted temp dir)
        .arg("--edition=2021")
        .arg("--crate-type=lib")
        .arg("--emit=metadata")
        .arg("-o")
        .arg(tmp.path().join("verify.rmeta"))
        .arg(&rs_file)
        .output()
        .map_err(|e| format!("failed to run rustc: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// Verify generated Rust code compiles with external crate dependencies.
pub fn verify_rust_compiles_with_deps(
    rust_code: &str,
    deps: &[(&str, &Path)],
) -> Result<(), String> {
    let tmp = TempDir::new().expect("tempdir");
    let rs_file = tmp.path().join("verify.rs");
    fs::write(&rs_file, rust_code).unwrap();

    let mut cmd = Command::new("rustc");
    cmd.current_dir(tmp.path())
        .arg("--edition=2021")
        .arg("--crate-type=lib")
        .arg("--emit=metadata")
        .arg("-o")
        .arg(tmp.path().join("verify.rmeta"));

    for (name, path) in deps {
        cmd.arg("--extern")
            .arg(format!("{}={}", name, path.display()));
    }

    cmd.arg(&rs_file);

    let output = cmd
        .output()
        .map_err(|e| format!("failed to run rustc: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

// =============================================================================
// Fixture-based compilation (reads .wj file from tests/fixtures/)
// =============================================================================

/// Compile a test fixture file by name (without .wj extension).
/// Reads from tests/fixtures/{name}.wj and compiles it.
pub fn compile_fixture(fixture_name: &str) -> Result<String, String> {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{}.wj", fixture_name));

    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("build");

    build_project(&fixture_path, &out_dir, CompilationTarget::Rust, false)
        .map_err(|e| e.to_string())?;

    let rs_name = format!("{}.rs", fixture_name);
    fs::read_to_string(out_dir.join(&rs_name))
        .map_err(|e| format!("Failed to read generated {}: {}", rs_name, e))
}

/// Compile inline source as `{name}.wj` inside a private temp dir (nothing is written into the repository).
pub fn compile_source(name: &str, source: &str) -> Result<String, String> {
    let tmp = TempDir::new().expect("tempdir");
    let src_dir = tmp.path().join("src");
    fs::create_dir_all(&src_dir).map_err(|e| e.to_string())?;
    let file = src_dir.join(format!("{}.wj", name));
    fs::write(&file, source).map_err(|e| e.to_string())?;
    let out_dir = tmp.path().join("build");
    build_project(&file, &out_dir, CompilationTarget::Rust, false).map_err(|e| e.to_string())?;
    let rs_name = format!("{}.rs", name);
    fs::read_to_string(out_dir.join(&rs_name))
        .map_err(|e| format!("Failed to read generated {}: {}", rs_name, e))
}

// =============================================================================
// Path helpers
// =============================================================================

/// Convert a path to TOML-safe string (forward slashes, no Windows \\?\ prefix).
pub fn path_to_toml_string(path: &Path) -> String {
    let s = path.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.replace('\\', "/")
}

/// Get the path to the `wj` compiler binary (tip / dev build under test).
pub fn wj_binary() -> PathBuf {
    PathBuf::from(std::env::var("CARGO_BIN_EXE_wj").unwrap_or_else(|_| env!("CARGO_BIN_EXE_wj").to_string()))
}
