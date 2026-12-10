//! `wj test --interpret --timeout SECS`: a watchdog thread that knows which test is running. A test still running after
//! the limit stops the whole run with exit status 124 (the status of `wj run --limits`), naming the test and its file,
//! so a hang never ends a run in silence. The tracker is handed to the test loop (`runner.rs`); it is never a static.
//!
//! The stop is cooperative, like the `--limits wall` limit: the watchdog sets a flag the interpreter polls every 1024
//! steps, the test ends, the loop stops, and everything unwinds normally (scratch directories removed, crate and MCP
//! hosts and their child processes dropped). Only when the test does not reach a poll within [`GRACE`] (a blocking
//! host call) does the watchdog fall back to removing this process's scratch directories and `process::exit`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Exit status of a run stopped by `--timeout` (as `wj run --limits`).
pub const TIMEOUT_EXIT: i32 = 124;

/// How long the cooperative stop gets before the watchdog exits the process itself.
const GRACE: Duration = Duration::from_secs(3);

struct Running {
    file: PathBuf,
    name: String,
    started: Instant,
}

/// What a timed-out run reports: the stdout line, the stderr error, and the test it names.
#[derive(Clone, Debug)]
pub struct TimeoutReport {
    pub line: String,
    pub error: String,
    pub file: PathBuf,
    pub name: String,
    pub limit_secs: u64,
}

impl TimeoutReport {
    /// The machine-readable form (`--json`): what the run reports in place of the plain `TIMEOUT` line.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({ "name": self.name, "file": self.file.display().to_string(), "limit_secs": self.limit_secs, "message": self.error })
    }
}

#[derive(Default)]
struct Shared {
    running: Mutex<Option<Running>>,
    fired: Mutex<Option<TimeoutReport>>,
    stop: Arc<AtomicBool>,
}

/// Marks the test that is running (cheap to clone; shared with the watchdog thread).
#[derive(Clone, Default)]
pub struct Tracker(Arc<Shared>);

impl Tracker {
    /// `name` in `file` starts now.
    pub fn begin(&self, file: &Path, name: &str) {
        if let Ok(mut g) = self.0.running.lock() {
            *g = Some(Running { file: file.to_path_buf(), name: name.to_string(), started: Instant::now() });
        }
    }

    /// No test is running.
    pub fn end(&self) {
        if let Ok(mut g) = self.0.running.lock() {
            *g = None;
        }
    }

    /// The flag the interpreter polls (`Interpreter::set_stop_flag`): set once a test is overdue.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.0.stop.clone()
    }

    /// The report of the timeout, once the watchdog has fired.
    pub fn fired(&self) -> Option<TimeoutReport> {
        self.0.fired.lock().ok().and_then(|g| g.clone())
    }

    /// The report of a test that has run for `limit` or longer, if one has.
    fn overdue(&self, limit: Duration) -> Option<TimeoutReport> {
        let g = self.0.running.lock().ok()?;
        let r = g.as_ref()?;
        let secs = limit.as_secs();
        (r.started.elapsed() >= limit).then(|| TimeoutReport {
            line: format!("test {} ... TIMEOUT", r.name),
            error: format!(
                "error: test `{}` in {} still running after {secs}s: the run was stopped by --timeout {secs} [test.timeout]",
                r.name,
                r.file.display()
            ),
            file: r.file.clone(),
            name: r.name.clone(),
            limit_secs: secs,
        })
    }
}

/// Remove the scratch directories (`wj-scratch-<pid>-*`) this process made: a `process::exit` runs no destructors.
fn remove_own_scratch() {
    let prefix = format!("wj-scratch-{}-", std::process::id());
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The watchdog thread; dropping it stops the thread.
pub struct Watchdog {
    tracker: Tracker,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watchdog {
    /// Watch every test begun on the returned tracker against `limit`. `json`: the run reports in JSON on stdout, so
    /// the fallback exit keeps the plain line off stdout.
    pub fn start(limit: Duration, json: bool) -> Watchdog {
        let tracker = Tracker::default();
        let done = Arc::new(AtomicBool::new(false));
        let (t, d) = (tracker.clone(), done.clone());
        let tick = (limit / 20).clamp(Duration::from_millis(5), Duration::from_millis(100));
        let thread = std::thread::Builder::new()
            .name("wj-test-watchdog".into())
            .spawn(move || {
                while !d.load(Ordering::Relaxed) {
                    if let Some(report) = t.overdue(limit) {
                        if let Ok(mut f) = t.0.fired.lock() {
                            *f = Some(report.clone());
                        }
                        t.0.stop.store(true, Ordering::Relaxed);
                        // the cooperative stop: the run ends, the loop stops and drops this watchdog
                        let deadline = Instant::now() + GRACE;
                        while Instant::now() < deadline {
                            if d.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        // the test never reached a poll (a blocking host call): clean up and leave
                        use std::io::Write;
                        if json {
                            println!("{}", serde_json::json!({ "mode": "interpreted", "success": false, "timed_out": report.json() }));
                            eprintln!("{}", report.line);
                        } else {
                            println!("{}", report.line);
                        }
                        let _ = std::io::stdout().flush();
                        eprintln!("{}", report.error);
                        remove_own_scratch();
                        std::process::exit(TIMEOUT_EXIT);
                    }
                    std::thread::sleep(tick);
                }
            })
            .ok();
        Watchdog { tracker, done, thread }
    }

    pub fn tracker(&self) -> Tracker {
        self.tracker.clone()
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
