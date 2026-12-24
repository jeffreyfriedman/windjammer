// wj run - Compile and execute Windjammer file
//
// This command builds the project to a temporary directory and then runs it.

use anyhow::{bail, Result};
use colored::*;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// How a run reports: the diagnostic format and whether build progress is shown. The CLI driver decides (`--error-format`,
/// `WJ_ERROR_FORMAT`, `WJ_PROGRESS`, whether stderr is a terminal; ADR-0037); library code never reads the environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct Output {
    pub format: crate::diagnostics::render::Format,
    /// "Running", "Building Windjammer project", "Transpilation complete" on stderr.
    pub progress: bool,
}

impl Output {
    /// Progress on a terminal only; a pipe (a script, an agent) gets the program's output and diagnostics.
    pub fn for_stderr(format: crate::diagnostics::render::Format, progress_override: Option<bool>) -> Output {
        use std::io::IsTerminal;
        Output { format, progress: progress_override.unwrap_or_else(|| std::io::stderr().is_terminal()) }
    }
}

pub fn execute(path: &Path, args: &[String], target_str: &str) -> Result<()> {
    let code = execute_status(path, args, target_str, false, Output::for_stderr(Default::default(), None))?;
    if code != 0 {
        bail!("Program exited with error");
    }
    Ok(())
}

/// Build and run; returns the program's exit status (stdout carries only program output: the
/// banner and cargo's progress go to stderr).
pub fn execute_status(path: &Path, args: &[String], target_str: &str, release: bool, out: Output) -> Result<i32> {
    if out.progress {
        crate::neprintln!(
            "{} {} (target: {})",
            "Running".green().bold(),
            path.display(),
            target_str
        );
    }

    // Create temporary build directory
    let temp_dir = TempDir::new()?;
    let output_dir = temp_dir.path();

    // Go / JavaScript / TypeScript: build a ready-to-run directory, then run it with the native toolchain.
    if matches!(target_str.to_lowercase().as_str(), "javascript" | "js" | "typescript" | "ts" | "go" | "golang") {
        crate::cli::build::execute(
            path,
            Some(output_dir),
            false,
            target_str,
            crate::cli::build::BuildOptions { tree_shake: false, source_maps: false, unchecked_arithmetic: false, mem_report: false, locked: false },
            false, // check
            false, // raw_errors
            false, // fix
            false, // verbose
            false, // quiet
            None,  // filter_file
            None,  // filter_type
            false, // library
            false, // module_file
            false, // run_cargo - run.rs handles execution itself
            true,  // enable_lint
            false, // no_generate_cargo_toml
            &[],   // metadata
            false, // json_output
            false, // ir_shadow_validate
        )?;
        let command = || {
            let mut cmd = match target_str.to_lowercase().as_str() {
                "go" | "golang" => {
                    let mut c = Command::new("go");
                    c.arg("run").arg(".");
                    c
                }
                "typescript" | "ts" => {
                    let mut c = Command::new("node");
                    c.arg("main.ts");
                    c
                }
                _ => {
                    let mut c = Command::new("node");
                    c.arg("main.mjs");
                    c
                }
            };
            cmd.current_dir(output_dir).args(args);
            cmd
        };
        // `wj run --compiled --stdin-text A --stdin-text B`: built once, run once per input (cli::stdin_text)
        if let Some(inputs) = crate::cli::stdin_text::compiled_inputs() {
            return Ok(crate::cli::stdin_text::each_input(inputs, |bytes| crate::cli::stdin_text::feed(command(), bytes)));
        }
        let status = command().status()?;
        return Ok(status.code().unwrap_or(1));
    }

    // Rust/wasm: a stable per-source directory keeps the program crate warm between runs.
    let program = match build_native(path, target_str, release, out)? {
        Native::Failed(code) => return Ok(code),
        Native::Built(program) => program,
        Native::NoProgram(workdir) => return Ok(cargo_run(&workdir, release, args).status()?.code().unwrap_or(1)),
    };
    let _tree = crate::cargo_cache::active::hold(crate::cargo_cache::TargetKind::Shared);
    if let Some(inputs) = crate::cli::stdin_text::compiled_inputs() {
        return Ok(crate::cli::stdin_text::each_input(inputs, |bytes| crate::cli::stdin_text::feed(program.command(args), bytes)));
    }
    let status = program.command(args).status()?;
    Ok(status.code().unwrap_or(1))
}

/// What `build_native` made of a program.
pub enum Native {
    /// The executable this build produced (`run_exe`): no other build can replace it.
    Built(crate::cli::run_exe::RunExe),
    /// The build succeeded but made no program (the wasm target makes a library); its work directory.
    NoProgram(std::path::PathBuf),
    /// The build failed (diagnostics already printed): the exit status to use.
    Failed(i32),
}

/// `cargo run` in `workdir`, for a build that made no program: cargo says why there is nothing to run.
fn cargo_run(workdir: &Path, release: bool, args: &[String]) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.args(["run", "--quiet", "--manifest-path"]).arg(workdir.join("Cargo.toml"));
    if release {
        cmd.arg("--release");
    }
    if !release {
        crate::cargo_cache::build_profile::apply_fast_dev_env(&mut cmd);
    }
    // the caller holds the tree while the command runs (`cargo_cache::active::hold`)
    drop(crate::cargo_cache::configure_cargo_command(&mut cmd, crate::cargo_cache::TargetKind::Shared));
    // rustc's warnings about the generated Rust are not about the `.wj` source: never replayed (ADR-0037)
    cmd.env("CARGO_BUILD_WARNINGS", "allow");
    // Forward arguments to the program
    if !args.is_empty() {
        cmd.arg("--").args(args);
    }
    cmd
}

/// Transpile and `cargo build` the program into its stable per-source directory, without running it (`wj run
/// --compiled` and `wj run --verify`). Records the compiled verdict (ADR-0033).
pub fn build_native(path: &Path, target_str: &str, release: bool, out: Output) -> Result<Native> {
    let workdir = crate::cargo_cache::build_profile::run_workdir(path);
    let output_dir = workdir.as_path();
    // Build to temp directory (build_project handles both files and directories)
    let target = match target_str.to_lowercase().as_str() {
        "rust" => crate::CompilationTarget::Rust,
        "wasm" | "webassembly" => crate::CompilationTarget::Wasm,
        _ => bail!(
            "Unknown target: {}. Use 'rust', 'go', 'javascript', 'typescript', or 'wasm'",
            target_str
        ),
    };

    // `std::caps` is the runtime's own (ADR-0009); a std module that does not exist, or a `std::` path std does not
    // declare, is not left to rustc (it would reach Rust's own std past the grant): refused before anything is
    // generated, here as in `wj build`
    crate::check::build_gates::stop_compiled_run(path, &mut |text| crate::neprintln!("{text}"))?;
    if matches!(target, crate::CompilationTarget::Rust) {
        build_windjammer_dependencies(path, out)?;
    }
    // Concurrent runs of one source share this directory: transpile, compile and taking the executable are one step,
    // so no process compiles a half-written file and each run executes the program of the source it read.
    let lock = std::fs::File::create(output_dir.join(".lock"))?;
    lock.lock()?;
    build_quietly(path, output_dir, target, out)?;

    // Compile first with machine-readable output, so a rustc error reaches the user as a Windjammer
    // diagnostic on the `.wj` source (code, hint, location) and never as raw Rust compiler text.
    let _ = crate::cargo_cache::reclaim();
    let native = match compile_or_report(output_dir, release, path, out.format)? {
        Err(code) => Native::Failed(code),
        Ok(cargo_json) => match crate::cli::run_exe::RunExe::take(output_dir, &cargo_json)? {
            Some(program) => Native::Built(program),
            None => Native::NoProgram(workdir),
        },
    };
    let _ = lock.unlock();
    Ok(native)
}

/// Transpile with the compiler's progress output on stderr, so `wj run --compiled` keeps stdout for the program
/// (the interpreted and compiled runs must print the same bytes). Inside the `wj` binary the build runs as a
/// child `wj build --no-cargo` with stdout redirected to stderr; elsewhere (library callers) in-process.
fn build_quietly(path: &Path, output_dir: &Path, target: crate::CompilationTarget, out: Output) -> Result<()> {
    let exe = std::env::current_exe().ok().filter(|e| e.file_stem().is_some_and(|s| s == "wj"));
    let (Some(exe), crate::CompilationTarget::Rust) = (exe, target) else {
        // in-process (a `wj` copy under another name, a library caller): the same lint mode as the child build below
        let _warn = RunLintsWarn::set();
        return crate::build_project(path, output_dir, target, true);
    };
    let status = Command::new(exe)
        .arg("build")
        .arg(path)
        .arg("--output")
        .arg(output_dir)
        .arg("--no-cargo")
        // Line maps let rustc errors land on the right `.wj` line (diagnostics::rustc_map).
        .arg("--source-maps")
        // a run is not a release gate: Rust-leakage lints print as warnings and the program still runs
        .env(crate::linter::rust_leakage::RUN_LINTS_WARN, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(if out.progress { std::process::Stdio::inherit() } else { std::process::Stdio::piped() })
        .output()?;
    use std::io::Write;
    // Without progress, the child's incremental-cache notes (`⚡ ...`, `⟳ ...`) are dropped; its diagnostics are kept.
    let kept: String = String::from_utf8_lossy(&status.stderr)
        .lines()
        .filter(|l| !is_cache_note(l))
        .map(|l| format!("{l}\n"))
        .collect();
    // The agent format (ADR-0037) is one line per diagnostic: the child prints lints in the human layout.
    let cwd = std::env::current_dir().ok().map(|d| d.to_string_lossy().to_string());
    let kept = if out.format == crate::diagnostics::render::Format::Agent {
        crate::diagnostics::render::agent_lint_text(&kept, cwd.as_deref())
    } else {
        crate::diagnostics::render::collapse_repeated_lint_blocks(&kept, cwd.as_deref())
    };
    std::io::stderr().write_all(kept.as_bytes())?;
    // Progress only: the "run cargo build manually" hints do not apply to `wj run`; shown when `out.progress` (ADR-0037).
    if out.progress {
        let progress: String = String::from_utf8_lossy(&status.stdout)
            .lines()
            .filter(|l| !l.contains("cargo build"))
            .map(|l| format!("{l}\n"))
            .collect();
        std::io::stderr().write_all(progress.as_bytes())?;
    }
    if !status.status.success() {
        bail!("build failed");
    }
    Ok(())
}

/// `RUN_LINTS_WARN` set for the scope of an in-process build of `wj run` / `wj run --verify`, then put back.
struct RunLintsWarn {
    was_set: bool,
}

impl RunLintsWarn {
    fn set() -> Self {
        let name = crate::linter::rust_leakage::RUN_LINTS_WARN;
        let was_set = crate::compiler_config::env_flag(name);
        std::env::set_var(name, "1");
        RunLintsWarn { was_set }
    }
}

impl Drop for RunLintsWarn {
    fn drop(&mut self) {
        if !self.was_set {
            std::env::remove_var(crate::linter::rust_leakage::RUN_LINTS_WARN);
        }
    }
}

/// An incremental-compilation status line of `wj build` (not a diagnostic).
fn is_cache_note(line: &str) -> bool {
    line.starts_with('\u{26a1}') || line.starts_with('\u{27f3}')
}

/// Build every Windjammer source package the program reaches (`package::graph::build_order`: direct and transitive,
/// dependencies before dependents) into its `gen/` crate, which the generated `Cargo.toml` of every dependent then
/// links (ADR-0010). A package shared by two dependents (a diamond) is therefore one crate in the Cargo graph.
/// A package is skipped when its `gen/` was written by this compiler and is newer than its sources and than the
/// `gen/` of each of its dependencies.
fn build_windjammer_dependencies(path: &Path, out: Output) -> Result<()> {
    let Some(root) = crate::module_system::project::find_manifest_dir(path) else { return Ok(()) };
    let steps = crate::package::graph::build_order(&root).map_err(|e| anyhow::anyhow!(e))?;
    let mut rebuilt: Vec<std::path::PathBuf> = Vec::new();
    for step in steps {
        let (Some(dep_root), Some(src)) = (step.node.root.clone(), step.node.source_root()) else { continue };
        let gen = dep_root.join("gen");
        // Two `wj run` processes (other applications sharing this package) must not write one `gen/` at once. The
        // lock lives in the compiler's cache, so it needs no write access to the dependency's own tree.
        let lock = std::fs::File::create(crate::cargo_cache::build_profile::run_workdir(&dep_root).join(".dep-gen.lock"))?;
        lock.lock()?;
        let inputs = dependency_inputs_hash(&dep_root, &src, &step.depends_on);
        let dependency_rebuilt = step.depends_on.iter().any(|d| rebuilt.contains(d));
        // A `gen/` another compiler wrote (or one generated under the other lint mode) is regenerated.
        let same_compiler = crate::compiler::incremental::is_compiler_stamp_fresh_for(&gen, true);
        let recorded = std::fs::read_to_string(gen.join(INPUTS_MARKER)).ok();
        let fresh = same_compiler
            && !dependency_rebuilt
            && recorded.as_deref().map(str::trim) == Some(inputs.as_str())
            && gen.join("Cargo.toml").is_file()
            && links_generated_crates(&gen, &step.depends_on);
        if !fresh {
            crate::neprintln!(
                "{} dependency {} ({})",
                "Building".green().bold(),
                step.node.name,
                src.display()
            );
            build_quietly(&src, &gen, crate::CompilationTarget::Rust, out)?;
            // recomputed: the build wrote `metadata.json`, which dependents hash
            let _ = std::fs::write(gen.join(INPUTS_MARKER), dependency_inputs_hash(&dep_root, &src, &step.depends_on));
            rebuilt.push(step.dir);
        }
        let _ = lock.unlock();
    }
    Ok(())
}

/// The file in a dependency's `gen/` that records the inputs it was generated from.
const INPUTS_MARKER: &str = ".wj-dep-inputs";

/// A digest of everything a dependency's `gen/` is a function of: its source files (names and contents, not
/// mtimes: a deleted, renamed or mtime-preserving-copied file changes it), its `wj.toml`, the API files of the
/// packages it depends on (`gen/metadata.json`), the compiler, and the lint mode.
fn dependency_inputs_hash(dep_root: &Path, src: &Path, depends_on: &[std::path::PathBuf]) -> String {
    use std::hash::{Hash, Hasher};
    fn files(dir: &Path, top: bool, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                // the package's own generated output and build directories are not sources
                let skipped = top && p.file_name().is_some_and(|n| n == "gen" || n == "target");
                if !skipped && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
                    files(&p, false, out);
                }
            } else {
                out.push(p);
            }
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut list = Vec::new();
    files(src, true, &mut list);
    list.sort();
    for f in &list {
        f.strip_prefix(src).unwrap_or(f).hash(&mut h);
        std::fs::read(f).unwrap_or_default().hash(&mut h);
    }
    std::fs::read(dep_root.join("wj.toml")).unwrap_or_default().hash(&mut h);
    for d in depends_on {
        d.hash(&mut h);
        std::fs::read(d.join("gen").join("metadata.json")).unwrap_or_default().hash(&mut h);
    }
    crate::compiler::incremental::compiler_build_identity().hash(&mut h);
    true.hash(&mut h); // the lint mode of a run's dependency builds (`RUN_LINTS_WARN`)
    format!("{:016x}", h.finish())
}

/// Does the generated manifest in `gen` link, for each of `dependencies` (already built), the crate a manifest
/// written now would link? A manifest written before a dependency had a `gen/` names a copy derived elsewhere from
/// the same sources, which Cargo treats as a second package of the same name. Paths are compared as the files they
/// name (canonical), so a symlinked, relative or absolute spelling of one directory is one directory. "Written now"
/// means by this run's dependency build, whose lint mode (`RUN_LINTS_WARN`) this process does not have: it links a
/// `gen/` stamped `lints=warn`, which a strict build would not.
fn links_generated_crates(gen: &Path, dependencies: &[std::path::PathBuf]) -> bool {
    use crate::cargo_toml::dependency_management::{sanitize_path_for_toml, windjammer_package_build_dir_for};
    let Ok(manifest) = std::fs::read_to_string(gen.join("Cargo.toml")) else { return false };
    let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| std::path::PathBuf::from(p));
    let linked: Vec<std::path::PathBuf> = manifest
        .split("path = \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(canon)
        .collect();
    dependencies.iter().all(|d| {
        let wanted = windjammer_package_build_dir_for(sanitize_path_for_toml(&d.canonicalize().unwrap_or_else(|_| d.clone())), true);
        linked.contains(&canon(&wanted))
    })
}

/// `cargo build` the generated crate: cargo's JSON messages, or (diagnostics printed) the exit status of a failed build.
fn compile_or_report(output_dir: &Path, release: bool, source: &Path, format: crate::diagnostics::render::Format) -> Result<std::result::Result<String, i32>> {
    let mut build = Command::new("cargo");
    build.args(["build", "--quiet", "--message-format=json"]).current_dir(output_dir);
    if release {
        build.arg("--release");
    } else {
        // the profile of `wj build`, whose dependency artifacts are then reused
        crate::cargo_cache::build_profile::apply_fast_dev_env(&mut build);
    }
    let _tree = crate::cargo_cache::configure_cargo_command(&mut build, crate::cargo_cache::TargetKind::Shared);
    let out = build.output()?;
    if out.status.success() {
        crate::cli::verdict::record(source, crate::cli::verdict::Outcome::Accepted, release);
        return Ok(Ok(String::from_utf8_lossy(&out.stdout).into_owned()));
    }
    let text = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    let diags = crate::cli::build_json::map_cargo_failure_in(output_dir, &text, Some(if source.is_dir() { source } else { source.parent().unwrap_or(Path::new(".")) }));
    let only_unparsed = diags.len() == 1 && diags[0].message.contains("could not be parsed");
    if !only_unparsed && !diags.is_empty() {
        // a compile error is a property of the content and the compiler: later interpreted runs mention it (ADR-0033)
        let errors = diags.iter().filter(|d| d.is_error()).count().max(1);
        let first = diags.first().map(crate::cli::verdict::summary);
        crate::cli::verdict::record(source, crate::cli::verdict::Outcome::Rejected { errors, first }, release);
    }
    for d in &diags {
        crate::neprint!(
            "{}",
            crate::diagnostics::render::render_as(d, &|f| std::fs::read_to_string(f).ok(), format)
        );
    }
    if only_unparsed {
        // Not a compile error (for example a dependency could not be fetched): cargo's own text is the diagnostic.
        crate::neprintln!("{}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(Err(1))
}
