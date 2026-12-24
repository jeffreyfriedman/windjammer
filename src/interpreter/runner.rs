//! CLI port: running files/projects and test files in the interpreter, without cargo or rustc.
//!
//! This is the only module that touches process-level concerns (stdout/stderr text, exit codes,
//! big-stack threads). The evaluator itself stays pure.

use super::compiled_facts::WidthShare;
use super::parse_share::ParseShare;

/// The interpreter's debug and measurement switches, one definition for every command that runs programs in the
/// interpreter (`wj run`, `wj test --interpret`): a switch added here reaches both, through `apply`.
#[derive(Clone, Debug, clap::Args)]
pub struct JitSwitches {
    /// Interpreted runs: report on stderr which loops run as machine code and why others do not (`wj test`: the
    /// counters of the whole run, once)
    #[arg(long, env = "WJ_JIT_DEBUG", hide = true, action = clap::ArgAction::SetTrue, value_parser = clap::builder::FalseyValueParser::new())]
    pub jit_debug: bool,

    /// Interpreted runs (resolved engine): run a writing loop (`for p in mut v`) whose body uses `p` only through
    /// field paths as an index loop over `v`'s element rows (on by default; `WJ_FOR_MUT_LOWER=0` turns it off)
    #[arg(long, env = "WJ_FOR_MUT_LOWER", hide = true, action = clap::ArgAction::SetTrue, default_value = "true", value_parser = clap::builder::FalseyValueParser::new())]
    pub for_mut_lower: bool,

    /// Interpreted runs (debug builds only): leave one machine-code check out (mutation tests)
    #[arg(long, value_name = "NAME", env = "WJ_JIT_MUTANT", hide = true)]
    pub jit_mutant: Option<String>,

    /// Interpreted runs (debug switch): inline a step loop's call statement into the loop's machine code, or call it natively
    #[arg(long, env = "WJ_JIT_INLINE_STEP", hide = true, action = clap::ArgAction::SetTrue, value_parser = clap::builder::FalseyValueParser::new())]
    pub jit_inline_step: bool,

    /// Interpreted runs (test switch; always on in debug builds): an exit inside an inlined step call checks the
    /// callee's shadow stores against the exit's own values
    #[arg(long, env = "WJ_JIT_SHADOW_CHECK", hide = true, action = clap::ArgAction::SetTrue, value_parser = clap::builder::FalseyValueParser::new())]
    pub jit_shadow_check: bool,

    /// Interpreted runs (resolved engine): `force` runs every eligible loop through the GPU worker, each result
    /// verified against the CPU (the output is the CPU's); `off` (the default) never does
    #[arg(long, value_name = "MODE", env = "WJ_GPU", hide = true, default_value = "off", value_parser = ["off", "force"])]
    pub gpu: String,

    /// Interpreted runs: the GPU worker's spool directory (default: the user's cache directory)
    #[arg(long, value_name = "DIR", env = "WJ_GPU_SPOOL", hide = true)]
    pub gpu_spool: Option<PathBuf>,
}

/// The switches as a command line without them sets them (the writing-loop lowering is on by default).
impl Default for JitSwitches {
    fn default() -> Self {
        JitSwitches { jit_debug: false, for_mut_lower: true, jit_mutant: None, jit_inline_step: false, jit_shadow_check: false, gpu: "off".into(), gpu_spool: None }
    }
}

impl JitSwitches {
    /// Sets the switches on a fresh interpreter (every interpreter a command creates for a program or a test).
    pub fn apply(&self, it: &mut Interpreter) {
        let JitSwitches { jit_debug, for_mut_lower, jit_mutant, jit_inline_step, jit_shadow_check, gpu, gpu_spool } = self;
        it.jit_debug = *jit_debug;
        it.jit_mutant = jit_mutant.clone();
        // mutant `switchplumb` (debug builds): the test path forgets the two behavior switches (tests/interpreter_test_switches_test.rs)
        let drop_plumbing = it.mutant("switchplumb");
        it.for_mut_lower = *for_mut_lower && !drop_plumbing;
        it.jit_inline_step = *jit_inline_step && !drop_plumbing;
        it.jit_shadow_check = *jit_shadow_check;
        it.gpu_force = gpu == "force";
        it.gpu_spool = gpu_spool.clone();
    }
}

/// What the tests of one run share (each `None`: every test does its own work, as before).
#[derive(Clone, Default)]
struct Shares {
    width: Option<std::sync::Arc<WidthShare>>,
    parse: Option<std::sync::Arc<ParseShare>>,
    /// The switches every test's interpreter gets (the same ones `wj run` sets).
    switches: JitSwitches,
    /// The fast-path counters of the tests run so far (printed once with `--jit-debug`).
    fast: std::cell::RefCell<super::engine::FastHits>,
    /// `wj test --interpret --timeout`: the running test, watched by the timeout thread.
    watch: Option<Watch>,
}
use super::engine::Interpreter;

/// The `--timeout` watchdog's handle on the running test. The watchdog thread reads the clock, which wasm32 does
/// not have, so the playground build gets an inert handle: nothing arms it, and every method does nothing.
#[cfg(not(target_arch = "wasm32"))]
type Watch = super::test_watchdog::Tracker;

#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
struct Watch;

#[cfg(target_arch = "wasm32")]
impl Watch {
    fn begin(&self, _file: &std::path::Path, _name: &str) {}
    fn end(&self, _stopped: bool) {}
    fn stop_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        Default::default()
    }
    fn fired(&self) -> Option<()> {
        None
    }
}
use super::error::{ErrorKind, RuntimeError};
use super::value::Value;
use std::path::{Path, PathBuf};

/// Exit status conventions: 0 ok, 101 panic (like Rust), N for `process::exit(N)`,
/// 2 for "unsupported in the interpreter", 1 for everything else.
pub fn exit_code_for(e: &RuntimeError) -> i32 {
    match &e.kind {
        ErrorKind::Panic => 101,
        ErrorKind::Exit(n) => *n,
        ErrorKind::Unsupported => 2,
        ErrorKind::Semantic => 1,
        ErrorKind::CapabilityDenied => 126,
        ErrorKind::Limit => 124,
    }
}

/// Find the entry `.wj` file for a path: a file, or a project directory (`main.wj`, `src/main.wj`, or the
/// default binary of its `wj.toml`). Discovery is `module_system::project`, shared with the compiled `wj run`.
/// The one place the runner reads the process environment for `env::vars()`.
fn host_env() -> Vec<(String, String)> {
    // `wasm32-unknown-unknown` has no environment and `vars()` panics there: the browser playground sees none.
    #[cfg(target_arch = "wasm32")]
    {
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::vars().collect()
    }
}

/// `WJ_DEBUG_FRAME_LIMIT=N` (debug builds only; release builds ignore it): the main thread's recursion is limited to
/// `N` nested calls instead of stack bytes (a task spawned by the program keeps its byte limit). The byte limit makes
/// the failing call depend on frame sizes, so on the engine and build; a frame count makes it the same everywhere, which
/// a test of where recursion stops needs (`tests/interpreter_jit_inline_step_test.rs`). Read from the run's snapshot of
/// the environment, like `env::vars`.
fn frame_limit(env: &[(String, String)]) -> Option<usize> {
    if !cfg!(debug_assertions) {
        return None;
    }
    env.iter().find(|(k, _)| k == "WJ_DEBUG_FRAME_LIMIT").and_then(|(_, v)| v.trim().parse().ok())
}

pub fn entry_file(path: &Path) -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().unwrap_or_default();
    crate::module_system::project::resolve_run_target(Some(path), &cwd, None).map(|t| t.entry)
}

/// Stack of the interpreter thread; recursion is limited by the bytes actually used (not a frame count),
/// so the limit does not depend on debug/release frame sizes.
/// Name of the big-stack thread; an interpreter created on it bounds recursion by stack bytes.
pub(crate) const BIG_STACK_THREAD: &str = "wj-interpreter";
#[cfg(target_pointer_width = "64")]
pub(crate) const STACK_BYTES: usize = 4 << 30;
/// 32-bit hosts (the wasm playground, ADR-0034) cannot address 4 GiB of stack.
#[cfg(not(target_pointer_width = "64"))]
pub(crate) const STACK_BYTES: usize = 512 << 20;
pub(crate) const STACK_HEADROOM: usize = 256 << 20;

/// Run `f` on a thread with a large stack (deeply recursive programs).
pub fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name(BIG_STACK_THREAD.to_string())
        .stack_size(STACK_BYTES)
        .spawn(f)
        .expect("spawn interpreter thread")
        .join()
        .unwrap_or_else(|_| panic!("interpreter thread crashed"))
}

/// Knobs of a run (CLI flags): scheduler seed and deterministic time.
#[derive(Clone, Default)]
pub struct RunOptions {
    pub sched_seed: u64,
    /// `--hash-seed N`: permutes HashMap/HashSet iteration order (0 = key order).
    pub hash_seed: u64,
    pub deterministic_time: bool,
    /// `--allow-network`: plain http:// client requests are allowed.
    pub allow_network: bool,
    /// `--mock-http FILE`: canned responses for the http client (takes precedence).
    pub mock_http: Option<PathBuf>,
    /// `--engine=resolved`: compiled closure engine for the functions it supports.
    pub engine_resolved: bool,
    /// `--sandbox`: only `time`, `random` and `console` unless `--allow`ed (ADR-0021).
    pub sandbox: bool,
    /// `--allow EFFECT[=RESOURCE]` (repeatable).
    pub allow: Vec<String>,
    /// `--caps enforce|warn|off` (env `WJ_CAPS`): what the local profile does when no grant is given (default: enforce).
    pub caps_mode: String,
    /// `--record LOG`: run live and write every effect to `LOG` (ADR-0021 E3).
    pub record: Option<PathBuf>,
    /// `--replay LOG`: answer every effect from `LOG`, perform none; seeds and arguments come from the log's header.
    pub replay: Option<PathBuf>,
    /// `--simulate` (with `--seed`, `--faults`): run in the seeded world instead of the live one.
    pub simulate: Option<super::effect_port::sim::SimConfig>,
    /// Source positions of the journaled steps of `durable fn`s (`check::durable_sites::discover`).
    pub durable_sites: Vec<(PathBuf, usize, usize)>,
    /// `--journal DIR`: where `durable fn` runs keep their step journals (default: in memory).
    pub journal: Option<PathBuf>,
    /// `--crash-after N[:mid]`: exit abruptly after the N-th journaled step (tests of crash recovery).
    pub crash_after: Option<String>,
    /// `--bind NAME=ENDPOINT` (repeatable): MCP servers `mcp::call` may reach (`mock:FILE`, `stdio:COMMAND ARGS`).
    pub binds: Vec<String>,
    /// `--limits fuel=N,wall=SECS,output=BYTES,calls=N,mem=MB`.
    pub limits: Option<String>,
    /// `--result-json FILE`: exit status, effects used and resource use, as JSON.
    pub result_json: Option<PathBuf>,
    /// `--no-jit` / `WJ_JIT=0`: no machine code for hot integer functions (ADR-0020).
    pub no_jit: bool,
    /// `WJ_JIT_LOOP_HOT`: closure iterations before a loop enters machine code (default 256).
    pub jit_loop_hot: Option<u32>,
    /// The interpreter's debug and measurement switches, shared with `wj test --interpret` (`JitSwitches`).
    pub switches: JitSwitches,
    /// `--error-format json`: a failed run prints one diagnostics-schema report line on stderr (ADR-0036).
    pub json_errors: bool,
    /// `--no-locals`: leave the failing frame's bindings out of the error report.
    pub no_locals: bool,
}

/// Execute a program; program stdout goes to stdout, diagnostics to stderr. Returns the exit code.
pub fn run_path(path: &Path, args: Vec<String>) -> i32 {
    run_path_with(path, args, RunOptions::default())
}

pub fn run_path_with(path: &Path, args: Vec<String>, opts: RunOptions) -> i32 {
    let entry = match entry_file(path) {
        Ok(e) => e,
        Err(m) => {
            eprintln!("error: {}", m);
            return 1;
        }
    };
    match run_entry(&entry, args, EntryOptions { run: opts, ..EntryOptions::default() }) {
        RunOutcome::Exited(code) => code,
        RunOutcome::NeedsCompiled(_) => unreachable!("fallback disabled"),
    }
}

/// `wj run --pair-list FILE` (internal, ADR-0038 C4): every program FILE lists, run under the tree walker and then the
/// resolved engine in this process, each with deterministic time, no stdin, no arguments and the local profile's
/// grant, and printed as one JSON line per run: `{"file", "engine", "exit", "stdout", "stderr"}`. The drift fuzz step
/// compares the two engines on generated programs; one process for all of them saves a process start and a `wj check`
/// per run. The check is not run: it is the same for both engines, so it cannot make them differ (a program it would
/// refuse runs here, which only widens what the two engines are compared on).
pub fn run_pair_list(list: &Path, opts: RunOptions) -> i32 {
    let text = match std::fs::read_to_string(list) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", list.display());
            return 1;
        }
    };
    let files: Vec<PathBuf> = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
    with_big_stack(move || {
        for file in &files {
            for (engine, resolved) in [("walker", false), ("resolved", true)] {
                let (code, out, err) = pair_run(file, resolved, &opts);
                let line = serde_json::json!({ "file": file.display().to_string(), "engine": engine, "exit": code, "stdout": out, "stderr": err });
                println!("{line}");
            }
        }
        0
    })
}

/// One run of `run_pair_list`: exit status, captured stdout and stderr (the failure report included, as `wj run` prints it).
fn pair_run(file: &Path, resolved: bool, opts: &RunOptions) -> (i32, String, String) {
    let mut it = Interpreter::new_capturing();
    it.set_capture_stderr(true);
    it.guard_stack();
    it.hash_seed = opts.hash_seed;
    it.set_sched_seed(opts.sched_seed);
    it.set_deterministic_time(true);
    it.set_engine_resolved(resolved);
    it.set_jit(!opts.no_jit);
    if let Some(n) = opts.jit_loop_hot {
        it.jit_loop_hot = n;
    }
    match super::caps::gate_for_run(file, false, &[], false, &opts.caps_mode) {
        Ok(gate) => it.set_caps(gate),
        Err(m) => return (1, String::new(), format!("error: {m}\n")),
    }
    it.set_args(Vec::new());
    it.set_capture_locals(!opts.no_locals, Vec::new());
    it.set_real_sleep(false);
    let mut report = String::new();
    let code = match it.load_program_at(file) {
        Err(e) => {
            report = format!("{}\n", e.render());
            exit_code_for(&e)
        }
        Ok(()) => match it.call_main() {
            Ok(v) => main_result_code_in(&mut it, &v, false),
            Err(e) => {
                if !matches!(e.kind, ErrorKind::Exit(_)) {
                    report = format!("{}\n", e.render());
                }
                exit_code_for(&e)
            }
        },
    };
    it.flush();
    (code, it.get_output(), it.get_err_output() + &report)
}

/// Result of an interpreted run.
#[derive(Debug)]
pub enum RunOutcome {
    /// The program ran (or failed) in the interpreter; this is its exit status.
    Exited(i32),
    /// The program uses a registry-unsupported feature, detected at load time before anything ran
    /// (see `preflight.rs`); the caller should run it compiled. Only returned when `fallback` is set.
    NeedsCompiled(RuntimeError),
}

/// How `run_entry` runs a program.
#[derive(Default)]
pub struct EntryOptions {
    /// Return [`RunOutcome::NeedsCompiled`] on a preflight hit instead of printing the error.
    pub fallback: bool,
    /// Bridge library and the `extern fn`s it provides (ADR-0023), built by the CLI.
    pub host: Option<(PathBuf, Vec<super::host_bridge::ExternSig>)>,
    /// Crate host for the program's Rust crate calls (ADR-0031), built by the CLI.
    pub crates: Option<super::crate_host::CrateHost>,
    /// Apply source edits to the running program (ADR-0024).
    pub hot: bool,
    /// Scheduler seed, deterministic time, network policy.
    pub run: RunOptions,
}

/// Load and run `entry` in the interpreter.
pub fn run_entry(entry: &Path, args: Vec<String>, opts: EntryOptions) -> RunOutcome {
    let entry = entry.to_path_buf();
    with_big_stack(move || {
        let EntryOptions { fallback, host, crates, hot, run: opts } = opts;
        crate::debug_env::phase("interp-start");
        let mut it = Interpreter::new();
        crate::debug_env::phase("interp-new");
        it.set_env_snapshot(host_env()); // host input, like `args`
        it.guard_stack();
        if let Some(n) = frame_limit(&it.env_snapshot) {
            (it.stack_guard, it.max_depth) = (None, n);
        }
        it.hash_seed = opts.hash_seed;
        it.set_sched_seed(opts.sched_seed);
        it.set_deterministic_time(opts.deterministic_time);
        it.set_engine_resolved(opts.engine_resolved);
        it.set_jit(!opts.no_jit);
        if let Some(n) = opts.jit_loop_hot {
            it.jit_loop_hot = n;
        }
        opts.switches.apply(&mut it);
        if let Some(p) = &opts.mock_http {
            match super::builtins::std_http::HttpMode::mock_from_file(p) {
                Ok(m) => it.set_http_mode(m),
                Err(e) => {
                    eprintln!("error: {e}");
                    return RunOutcome::Exited(1);
                }
            }
        } else if opts.allow_network {
            it.set_http_mode(super::builtins::std_http::HttpMode::Real);
        }
        match super::caps::gate_for_run(&entry, opts.sandbox, &opts.allow, opts.allow_network, &opts.caps_mode) {
            Ok(gate) => it.set_caps(gate),
            Err(m) => {
                eprintln!("error: {m}");
                return RunOutcome::Exited(1);
            }
        }
        // a net.connect grant (wj.toml or --allow) turns the http port on; the grant limits which hosts
        if opts.mock_http.is_none() && !opts.allow_network && it.caps_grant_network() {
            it.set_http_mode(super::builtins::std_http::HttpMode::Real);
        }
        it.set_args(args);
        if let Err(m) = setup_effect_port(&mut it, &opts, &entry) {
            eprintln!("error: {m}");
            return RunOutcome::Exited(1);
        }
        // a live run waits out its sleeps; reproducible runs (deterministic time, simulation, record and replay,
        // which must stay byte-identical) keep them virtual (ADR-0021, "Sleep in live runs")
        it.set_capture_locals(!opts.no_locals, host_env().into_iter().map(|(_, v)| v).collect());
        it.set_real_sleep(!opts.deterministic_time && opts.simulate.is_none() && opts.record.is_none() && opts.replay.is_none());
        if let Err(m) = setup_code_mode(&mut it, &opts) {
            eprintln!("error: {m}");
            return RunOutcome::Exited(1);
        }
        if let Err(m) = setup_durable(&mut it, &opts, &entry) {
            eprintln!("error: {m}");
            return RunOutcome::Exited(1);
        }
        if let Some((lib, sigs)) = host {
            match super::host_bridge::HostLib::open(&lib, &sigs) {
                Ok(h) => it.attach_host(h),
                Err(m) => {
                    eprintln!("error: {}", m);
                    return RunOutcome::Exited(1);
                }
            }
        }
        if let Some(c) = crates {
            it.attach_crate_host(c);
        }
        crate::debug_env::phase("interp-setup");
        if let Err(e) = it.load_program_at(&entry) {
            if fallback && super::preflight::is_preflight(&e) {
                return RunOutcome::NeedsCompiled(e);
            }
            report_failure(&e, exit_code_for(&e), opts.json_errors);
            return RunOutcome::Exited(exit_code_for(&e));
        }
        crate::debug_env::phase("load");
        // `extern fn`s nothing serves: the default `wj run` picks the compiled path (it links them) before any effect; an
        // interpreted run proceeds, warns here, and traps at a call that executes
        if fallback {
            if let Some((_, e)) = it.unbridged_externs.first() {
                return RunOutcome::NeedsCompiled(e.clone());
            }
        }
        if !opts.json_errors {
            eprint!("{}", it.unbridged_extern_warnings());
        }
        if hot {
            it.enable_hot_reload();
        }
        let code = match it.call_main() {
            Ok(v) => main_result_code_in(&mut it, &v, opts.json_errors),
            Err(e) => {
                if !matches!(e.kind, ErrorKind::Exit(_)) {
                    report_failure(&e, exit_code_for(&e), opts.json_errors);
                }
                exit_code_for(&e)
            }
        };
        it.flush();
        crate::debug_env::phase("main");
        if it.jit_debug {
            eprintln!("{}", it.fast.line());
            eprintln!("{}", it.fallback.line());
        }
        if let Some(p) = &opts.result_json {
            let (steps, effect_calls, output_bytes) = it.usage();
            let doc = serde_json::json!({ "exit": code, "effects_used": it.effects_used(), "steps": steps, "effect_calls": effect_calls, "output_bytes": output_bytes });
            if let Err(e) = std::fs::write(p, doc.to_string()) {
                eprintln!("error: cannot write {}: {e}", p.display());
            }
        }
        RunOutcome::Exited(code)
    })
}

/// `fn main() -> Result<..>` returning `Err(e)`: like the compiled program, print `Error: {e:?}` on stderr and exit 1.
pub fn main_result_code(it: &mut Interpreter, v: &Value) -> i32 {
    main_result_code_in(it, v, false)
}

/// One failed run on stderr: the Rust-shaped text, or (`--error-format json`) one schema line.
fn report_failure(e: &RuntimeError, exit: i32, json: bool) {
    if json {
        eprintln!("{}", super::error_report::runtime_error_json(e, exit));
    } else {
        eprintln!("{}", e.render());
    }
}

fn main_result_code_in(it: &mut Interpreter, v: &Value, json: bool) -> i32 {
    if let Value::Enum(e) = v {
        if &*e.ty == "Result" && &*e.variant == "Err" {
            if let super::value::Payload::Tuple(items) = &e.payload {
                let text = items.first().map(|x| it.debug_string(x).unwrap_or_default()).unwrap_or_default();
                it.flush();
                if json {
                    let site = it.main_err_site.take();
                    it.write_err(&format!("{}\n", super::error_report::main_err_json(&text, site.as_ref())));
                } else {
                    it.write_err(&format!("Error: {text}\n"));
                }
                return 1;
            }
        }
    }
    0
}

/// `--bind` and `--limits` (ADR-0021 section 12): the tool bridge and the resource limits of a code-mode run.
fn setup_code_mode(it: &mut Interpreter, opts: &RunOptions) -> Result<(), String> {
    if let Some(text) = &opts.limits {
        it.set_limits(super::limits::LimitSpec::parse(text)?);
        it.set_engine_resolved(false); // fuel ticks in the tree walker; the compiled engine would not be counted
    }
    if opts.limits.is_none() && opts.result_json.is_some() {
        it.set_limits(super::limits::LimitSpec::default()); // no limits, but the run counts its steps and effect calls
    }
    for b in &opts.binds {
        let (name, spec) = b.split_once('=').ok_or_else(|| format!("--bind takes NAME=ENDPOINT, found `{b}`"))?;
        it.bind_mcp(name, spec)?;
    }
    Ok(())
}

/// `durable fn`: find the journaled steps of the program and install the journal (ADR-0021 E4).
fn setup_durable(it: &mut Interpreter, opts: &RunOptions, entry: &Path) -> Result<(), String> {
    use super::durable_rt::DurableCfg;
    let mut cfg = DurableCfg { dir: opts.journal.clone(), ..DurableCfg::default() };
    if let Some(c) = &opts.crash_after {
        let (n, mid) = DurableCfg::parse_crash(c)?;
        cfg.crash_after = Some(n);
        cfg.crash_mid = mid;
    }
    let _ = entry;
    if !opts.durable_sites.is_empty() || cfg.dir.is_some() {
        it.enable_durable(opts.durable_sites.clone(), cfg);
    }
    Ok(())
}

/// The grants a recording writes into its header: the `--allow` flags, and `--allow-network` as the two it stands for.
fn recorded_grants(opts: &RunOptions) -> Vec<String> {
    let mut grants = opts.allow.clone();
    if opts.allow_network {
        grants.extend(["net.connect=*".to_string(), "net.listen=*".to_string()]);
    }
    grants
}

/// `--record` / `--replay`: install the effect port. A replay takes the seeds, the time mode and the arguments from the
/// log's header, because they are part of what the recorded run was a function of.
pub fn setup_effect_port(it: &mut Interpreter, opts: &RunOptions, entry: &Path) -> Result<(), String> {
    use super::effect_port::{log, EffectPort};
    use rand::{RngCore, SeedableRng};
    if opts.record.is_some() && opts.replay.is_some() {
        return Err("--record and --replay cannot be used together".into());
    }
    if let Some(cfg) = &opts.simulate {
        if opts.record.is_some() || opts.replay.is_some() {
            return Err("--simulate cannot be combined with --record or --replay".into());
        }
        let root = super::caps::project_root(entry);
        let tmp = root.join(".wj-sim").join("tmp");
        install_simulation(it, cfg, &root, &tmp);
        return Ok(());
    }
    let program = log::digest(&std::fs::read(entry).map_err(|e| format!("cannot read {}: {e}", entry.display()))?);
    if let Some(path) = &opts.record {
        let rng_seed = rand::rngs::OsRng.next_u64();
        let header = log::Header {
            program,
            compiler: env!("CARGO_PKG_VERSION").to_string(),
            sched_seed: opts.sched_seed,
            sim_seed: None,
            hash_seed: opts.hash_seed,
            rng_seed,
            deterministic_time: opts.deterministic_time,
            args: it.args.clone(),
            grants: recorded_grants(opts),
        };
        it.rng = Some(rand::rngs::StdRng::seed_from_u64(rng_seed));
        it.set_port(EffectPort::record(path, header).map_err(|e| format!("cannot write {}: {e}", path.display()))?);
    } else if let Some(path) = &opts.replay {
        let port = EffectPort::replay(path, &program)?;
        let h = port.header.clone();
        it.hash_seed = h.hash_seed;
        it.set_sched_seed(h.sched_seed);
        it.set_deterministic_time(h.deterministic_time);
        it.set_args(h.args);
        it.rng = Some(rand::rngs::StdRng::seed_from_u64(h.rng_seed));
        it.set_port(port);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TestResult {
    pub file: PathBuf,
    pub name: String,
    pub passed: bool,
    pub message: String,
}

/// One test to run, as discovered by `wj test`'s shared discovery (`test_runner::test_discovery`).
#[derive(Debug, Clone)]
pub struct TestSpec {
    pub file: PathBuf,
    /// The function name.
    pub name: String,
    /// Name shown in reports (`mod::name` / `Type::name`), identical to the compiled listing.
    pub display_name: String,
    /// Inline `mod` path the function lives in (empty at the top level).
    pub mods: Vec<String>,
    /// `Some(type)` for a receiver-less associated function `Type::name()`.
    pub assoc: Option<String>,
    /// Journaled step positions of the file's `durable fn`s (empty without any).
    pub durable_sites: Vec<(PathBuf, usize, usize)>,
}

/// `wj test --simulate`: every test runs in the seeded world (ADR-0021 E3). With a seed range a test passes only if it passes
/// under every seed; the first failing seed ends that test's run and is named in the message with the command that reproduces it.
pub fn run_specs_simulated(specs: Vec<TestSpec>, sim: Option<SimRun>) -> Vec<TestResult> {
    run_specs_with(specs, sim, None, JitSwitches::default())
}

/// `run_specs_simulated` with the crate host for the project's Rust crate calls (ADR-0031): one host process
/// serves every test of the run.
pub fn run_specs_with(specs: Vec<TestSpec>, sim: Option<SimRun>, crates: Option<super::crate_host::CrateHost>, switches: JitSwitches) -> Vec<TestResult> {
    run_specs_debugged(specs, sim, crates, switches, None)
}

/// `run_specs_with`, with `timeout`: a test still running after it stops the run, naming the test and its file
/// (`test_watchdog.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run_specs_watched(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<super::crate_host::CrateHost>,
    switches: JitSwitches,
    timeout: Option<std::time::Duration>,
    json: bool,
) -> (Vec<TestResult>, Option<super::test_watchdog::TimeoutReport>) {
    let watchdog = timeout.map(|t| super::test_watchdog::Watchdog::start(t, json));
    let results = run_specs_debugged(specs, sim, crates, switches, watchdog.as_ref().map(|w| w.tracker()));
    let timed_out = watchdog.as_ref().and_then(|w| w.tracker().fired());
    (results, timed_out)
}

/// The run of `run_specs_with` and `run_specs_watched`: shared widths and parses, the `--jit-debug` counters.
fn run_specs_debugged(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<super::crate_host::CrateHost>,
    switches: JitSwitches,
    watch: Option<Watch>,
) -> Vec<TestResult> {
    let share = std::sync::Arc::new(WidthShare::new());
    let parse = std::sync::Arc::new(ParseShare::new());
    let debug = switches.jit_debug || crate::debug_env::enabled("WJ_JIT_DEBUG");
    let (results, fast) = run_specs_core(specs, sim, crates, Some(share.clone()), Some(parse.clone()), switches, watch);
    if debug {
        eprintln!("{}", fast.line());
        eprintln!("{}", parse.line());
        eprintln!("{}", share.line());
    }
    results
}

mod test_api;
pub use test_api::{run_specs_shared, run_specs_shared_with};

/// The one test loop: every test of `specs` in its own interpreter with `switches` applied; the results and the
/// summed fast-path counters of the run.
fn run_specs_core(
    specs: Vec<TestSpec>,
    sim: Option<SimRun>,
    crates: Option<super::crate_host::CrateHost>,
    width: Option<std::sync::Arc<WidthShare>>,
    parse: Option<std::sync::Arc<ParseShare>>,
    switches: JitSwitches,
    watch: Option<Watch>,
) -> (Vec<TestResult>, super::engine::FastHits) {
    let shares = Shares { width, parse, switches, fast: Default::default(), watch };
    with_big_stack(move || {
        let crates = crates.map(std::rc::Rc::new);
        let share = &shares;
        let mut results = Vec::new();
        for spec in specs {
            // a test the timeout watchdog stopped ends the run (`test_watchdog.rs`)
            if share.watch.as_ref().is_some_and(|w| w.fired().is_some()) {
                break;
            }
            results.push(match &sim {
                None => run_one_test(&spec, None, crates.as_ref(), share),
                Some(s) => run_seeds(&spec, s, crates.as_ref(), share),
            });
        }
        let fast = *share.fast.borrow();
        (results, fast)
    })
}

/// Seeds and fault rate of a simulated test run.
#[derive(Clone, Debug)]
pub struct SimRun {
    pub seeds: std::ops::RangeInclusive<u64>,
    pub faults: f64,
}

fn run_seeds(spec: &TestSpec, s: &SimRun, crates: Option<&std::rc::Rc<super::crate_host::CrateHost>>, share: &Shares) -> TestResult {
    for seed in s.seeds.clone() {
        let cfg = super::effect_port::sim::SimConfig { seed, faults: s.faults };
        let r = run_one_test(spec, Some(&cfg), crates, share);
        if !r.passed {
            let faults = if s.faults > 0.0 { format!(" --faults {}", s.faults) } else { String::new() };
            let message = format!(
                "{}\nseed {seed} failed; reproduce: wj test --interpret --simulate --seed {seed}{faults} --filter {} {}",
                r.message,
                spec.display_name,
                spec.file.display()
            );
            return TestResult { message, ..r };
        }
    }
    TestResult { file: spec.file.clone(), name: spec.display_name.clone(), passed: true, message: String::new() }
}

/// Ends the test the watchdog is watching when it goes out of scope, on any path out of `run_one_test`.
struct Ending<'a> {
    watch: Option<&'a Watch>,
    /// The test ended with the stop error (`Tracker::end`).
    stopped: bool,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        if let Some(w) = self.watch {
            w.end(self.stopped);
        }
    }
}

fn run_one_test(
    spec: &TestSpec,
    sim: Option<&super::effect_port::sim::SimConfig>,
    crates: Option<&std::rc::Rc<super::crate_host::CrateHost>>,
    share: &Shares,
) -> TestResult {
    // `end` runs on every way out of this function (the early return on a capabilities error included): a test left
    // marked as running would be fired on by the watchdog after it had returned.
    let mut ending = Ending {
        watch: share.watch.as_ref(),
        stopped: false,
    };
    if let Some(w) = ending.watch {
        w.begin(&spec.file, &spec.display_name);
    }
    let spec = spec.clone();
    let mut it = Interpreter::new_capturing();
    // A test of a nested project (`sub/wj.toml`) run from an outer root: relative paths mean the test's own project, as
    // when run from `sub/` (the compiled harness does the same, `mark_tests`); its grant is that project's.
    it.virtual_cwd = project_cwd(&spec.file);
    it.width_share = share.width.clone();
    it.parse_share = share.parse.clone();
    share.switches.apply(&mut it);
    if let Some(w) = &share.watch {
        it.set_stop_flag(w.stop_flag());
    }
    let env = host_env();
    // `WJ_TEST_ENGINE=walker` selects the tree walker (the drift gate compares the two engines on tests)
    let walker = env.iter().any(|(k, v)| k == "WJ_TEST_ENGINE" && v == "walker");
    it.set_env_snapshot(env);
    it.guard_stack();
    // the resolved engine, as `wj run` (ADR-0020); the walker runs what it does not compile
    it.set_engine_resolved(!walker);
    // tests are sandboxed like `wj run` (ADR-0021): the project's [capabilities], else the local profile
    let scratch = super::caps::Scratch::new();
    match super::caps::gate_for_run(&spec.file, false, &[], false, "") {
        Ok(gate) => it.set_caps(gate.map(|g| {
            let g = g.for_tests();
            match &scratch {
                Some(s) => g.with_scratch(s.path()),
                None => g,
            }
        })),
        Err(m) => return TestResult { file: spec.file, name: spec.display_name, passed: false, message: m },
    }
    if !spec.durable_sites.is_empty() {
        it.enable_durable(spec.durable_sites.clone(), Default::default());
    }
    if let Some(cfg) = sim {
        let tmp = scratch.as_ref().map(|s| s.path().to_path_buf()).unwrap_or_else(std::env::temp_dir);
        install_simulation(&mut it, cfg, &super::caps::project_root(&spec.file), &tmp);
    }
    if let Some(h) = crates {
        it.attach_shared_crate_host(h.clone());
    }
    let outcome = match it.load_test_program(&spec.file) {
        Ok(mut path) => {
            path.extend(spec.mods.iter().cloned());
            it.run_test(&path, spec.assoc.as_deref(), &spec.name)
        }
        Err(e) => Err(e),
    };
    // the test ended: a watchdog that fired on it counts only if the test was stopped (`Tracker::end`)
    ending.stopped = matches!(&outcome, Err(e) if e.kind == ErrorKind::Limit && e.message == super::limits::STOPPED);
    drop(ending);
    share.fast.borrow_mut().merge(&it.fast);
    let (passed, message) = match outcome {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e.render()),
    };
    TestResult { file: spec.file, name: spec.display_name, passed, message }
}

/// The project root of `file` when the process's working directory is not inside it (a test of a nested project run
/// from an outer root). The test's relative paths then resolve against its own project, the root its capability grant
/// covers; the process keeps its directory (see `virtual_cwd.rs`).
fn project_cwd(file: &Path) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let root = super::caps::project_root(file);
    let canon_cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    if canon_cwd.starts_with(&root) {
        return None;
    }
    std::fs::canonicalize(&root).ok().filter(|r| r.is_dir())
}

/// Put the interpreter in the simulated world for `cfg.seed`: virtual clock, seeded random numbers, scheduler and hash
/// order, in-memory file system rooted at `project` (with its `fixtures/`), `tmp` as the temp directory.
pub fn install_simulation(it: &mut Interpreter, cfg: &super::effect_port::sim::SimConfig, project: &Path, tmp: &Path) {
    use super::effect_port::{log, sim::World, EffectPort};
    use rand::SeedableRng;
    it.hash_seed = cfg.seed;
    it.set_sched_seed(cfg.seed);
    it.set_deterministic_time(true);
    it.rng = Some(rand::rngs::StdRng::seed_from_u64(cfg.seed));
    // relative paths resolve where the capability gate resolves them: the process's working directory
    let cwd = std::fs::canonicalize(it.current_dir_io().unwrap_or_default()).unwrap_or_default();
    let mut world = World::new(cfg, &cwd, tmp);
    world.load_fixtures(project);
    let header = log::Header {
        program: String::new(),
        compiler: env!("CARGO_PKG_VERSION").to_string(),
        sched_seed: cfg.seed,
        sim_seed: Some(cfg.seed),
        hash_seed: cfg.seed,
        rng_seed: cfg.seed,
        deterministic_time: true,
        args: Vec::new(),
        grants: Vec::new(),
    };
    it.set_port(EffectPort::simulate(world, header));
}

/// Print a cargo-test-like report. Returns the process exit code.
pub fn report_tests(results: &[TestResult]) -> i32 {
    report_tests_timed_out(results, false)
}

/// `report_tests`; `timed_out`: a test the `--timeout` watchdog stopped is not among `results` (the run printed its
/// `TIMEOUT` line), and it counts as a failure: the summary never says `ok` for a run that did not finish.
pub fn report_tests_timed_out(results: &[TestResult], timed_out: bool) -> i32 {
    for r in results {
        println!("test {}::{} ... {}", r.file.display(), r.name, if r.passed { "ok" } else { "FAILED" });
    }
    let failed: Vec<_> = results.iter().filter(|r| !r.passed).collect();
    for r in &failed {
        println!("\n---- {} ----\n{}", r.name, r.message);
    }
    let stopped = usize::from(timed_out);
    println!(
        "\ntest result: {}. {} passed; {} failed{} (interpreted, no cargo)",
        if failed.is_empty() && !timed_out { "ok" } else { "FAILED" },
        results.len() - failed.len(),
        failed.len() + stopped,
        if timed_out { " (1 timed out)" } else { "" }
    );
    if failed.is_empty() && !timed_out { 0 } else { 1 }
}

impl Interpreter {
    /// Run one test function (all cases for `@test_cases`).
    pub fn run_test(&mut self, mods: &[String], assoc: Option<&str>, name: &str) -> Result<(), RuntimeError> {
        let mut module = 0;
        for m in mods {
            module = *self.modules[module]
                .children
                .get(m)
                .ok_or_else(|| RuntimeError::new(ErrorKind::Semantic, format!("no module {} for test {}", m, name)))?;
        }
        let found = match assoc {
            Some(ty) => self.methods.get(&(super::register::base_type_name(ty), name.to_string())).cloned(),
            None => self.modules[module].funcs.get(name).cloned(),
        };
        let f = found.ok_or_else(|| RuntimeError::new(ErrorKind::Semantic, format!("no test named {}", name)))?;
        if f.decorators.iter().any(|d| d.name == "property_test") {
            return Err(RuntimeError::new(ErrorKind::Unsupported, "`@property_test` (generated inputs) is not interpreted; use `wj test`"));
        }
        let cases = f.decorators.iter().find(|d| d.name == "test_cases");
        let mut calls: Vec<Vec<Value>> = Vec::new();
        if let Some(d) = cases {
            for (_, e) in &d.arguments {
                let v = self.eval(e).map_err(|c| self.ctl_to_error(c))?;
                for case in self.to_items(v).map_err(|c| self.ctl_to_error(c))? {
                    calls.push(match case {
                        Value::Tuple(t) => t.to_vec(),
                        other => vec![other],
                    });
                }
            }
        } else {
            calls.push(Vec::new());
        }
        for args in calls {
            let r = self.call_func(&f, args, None);
            let v = self.finish(r)?;
            // a test returning `Err` fails, as the compiled harness fails it (Rust prints `Error: {e:?}` and the test fails)
            if let Value::Enum(e) = &v {
                if &*e.ty == "Result" && &*e.variant == "Err" {
                    let text = match &e.payload {
                        super::value::Payload::Tuple(items) => items.first().map(|x| self.debug_string(x).unwrap_or_default()).unwrap_or_default(),
                        _ => String::new(),
                    };
                    return Err(RuntimeError::new(ErrorKind::Panic, format!("test {name} returned Err: {text}")));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn ctl_to_error(&mut self, c: super::error::Ctl) -> RuntimeError {
        match c {
            super::error::Ctl::Err(e) => self.annotate(*e),
            _ => RuntimeError::new(ErrorKind::Semantic, "unexpected control flow"),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod end_guard_tests {
    use super::*;

    /// A test whose project has a manifest that does not parse returns early (the capabilities gate refuses it). The
    /// watchdog's tracker must not be left marked as running: a watchdog that looks later would fire on a test that is gone.
    #[test]
    fn a_test_that_fails_on_its_capabilities_still_ends_its_tracker() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("wj.toml"), "[package\nname = ").unwrap();
        let file = tmp.path().join("a_test.wj");
        std::fs::write(&file, "@test\nfn t() {\n    assert(true)\n}\n").unwrap();
        let spec = TestSpec {
            file,
            name: "t".into(),
            display_name: "t".into(),
            mods: Vec::new(),
            assoc: None,
            durable_sites: Vec::new(),
        };
        let tracker = super::super::test_watchdog::Tracker::default();
        let shares = Shares {
            watch: Some(tracker.clone()),
            ..Default::default()
        };
        let r = run_one_test(&spec, None, None, &shares);
        assert!(
            !r.passed,
            "the capabilities gate refused the manifest: {}",
            r.message
        );
        assert!(
            !tracker.is_running(),
            "the early return left the test marked as running"
        );
    }
}
