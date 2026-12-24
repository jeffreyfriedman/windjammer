//! `wj test --interpret --timeout SECS`: a watchdog thread that knows which test is running. A test still running after
//! the limit stops the whole run with exit status 124 (the status of `wj run --limits`), naming the test and its file,
//! so a hang never ends a run in silence. The tracker is handed to the test loop (`runner.rs`); it is never a static.
//!
//! The stop is cooperative, like the `--limits wall` limit: the watchdog sets the interpreter's stop flag (one contract
//! for both engines: the tree walker polls it every 1024 steps, the resolved engine at every loop iteration and call,
//! machine code at every loop head), the test ends, the loop stops, and everything unwinds normally (scratch
//! directories removed, crate and MCP hosts and their child processes dropped). Only when the test does not reach a
//! poll within [`GRACE`] (a blocking host call) does the watchdog fall back to removing this process's scratch
//! directories and `process::exit`.
//!
//! The stop has a second form for a test that never polls. A native builtin that blocks (a host call such as a socket
//! read or a child process wait) runs no interpreter step, so the flag is not seen; after [`GRACE`] the watchdog thread
//! reports the timeout itself, removes this process's scratch directories and exits with [`TIMEOUT_EXIT`], with no
//! unwinding (crate hosts and child processes are not dropped). Both forms need the tracker to know which test is
//! running, so `runner.rs` ends every test it began on every path out, the early return on a capabilities error
//! included (a test left marked would be stopped after it had returned).
//!
//! A test that finishes as the watchdog fires is reported as what it did: [`Tracker::end`] decides under the same lock
//! the watchdog fires under, so the test either ended first (no timeout) or was fired on and counts as stopped only if
//! it ended with the stop error.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Exit status of a run stopped by `--timeout` (as `wj run --limits`).
pub const TIMEOUT_EXIT: i32 = 124;

/// How long the cooperative stop gets before the watchdog exits the process itself.
const GRACE: Duration = Duration::from_secs(3);

struct Running {
    seq: u64,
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
    seq: AtomicU64,
}

/// Marks the test that is running (cheap to clone; shared with the watchdog thread).
#[derive(Clone, Default)]
pub struct Tracker(Arc<Shared>);

impl Tracker {
    /// `name` in `file` starts now.
    pub fn begin(&self, file: &Path, name: &str) {
        if let Ok(mut g) = self.0.running.lock() {
            let seq = self.0.seq.fetch_add(1, Ordering::Relaxed);
            *g = Some(Running { seq, file: file.to_path_buf(), name: name.to_string(), started: Instant::now() });
        }
    }

    /// The test ended. `stopped`: it ended with the stop error. A watchdog that fired on a test that ended otherwise
    /// (it passed, or failed on its own, just as the limit passed) is taken back: the real outcome stands and the
    /// run goes on, so the race is decided by what the test did, never by which thread was a tick earlier.
    pub fn end(&self, stopped: bool) {
        let Ok(mut running) = self.0.running.lock() else { return };
        *running = None;
        if let Ok(mut fired) = self.0.fired.lock() {
            if fired.is_some() && !stopped {
                *fired = None;
                self.0.stop.store(false, Ordering::Relaxed);
            }
        }
    }

    /// Is a test marked as running (begun and not ended)?
    #[cfg(test)]
    pub(super) fn is_running(&self) -> bool {
        self.0.running.lock().ok().is_some_and(|g| g.is_some())
    }

    /// The flag the interpreter polls (`Interpreter::set_stop_flag`): set once a test is overdue.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.0.stop.clone()
    }

    /// The report of the timeout, once the watchdog has fired.
    pub fn fired(&self) -> Option<TimeoutReport> {
        self.0.fired.lock().ok().and_then(|g| g.clone())
    }

    /// Fire on a test that has run for `limit` or longer: record the report and set the stop flag, both under the
    /// lock `end` takes. Returns the report and the test's number.
    fn fire(&self, limit: Duration) -> Option<(TimeoutReport, u64)> {
        let g = self.0.running.lock().ok()?;
        let r = g.as_ref()?;
        let secs = limit.as_secs();
        let report = (r.started.elapsed() >= limit).then(|| TimeoutReport {
            line: format!("test {} ... TIMEOUT", r.name),
            error: format!(
                "error: test `{}` in {} still running after {secs}s: the run was stopped by --timeout {secs} [test.timeout]",
                r.name,
                r.file.display()
            ),
            file: r.file.clone(),
            name: r.name.clone(),
            limit_secs: secs,
        })?;
        if let Ok(mut f) = self.0.fired.lock() {
            *f = Some(report.clone());
        }
        self.0.stop.store(true, Ordering::Relaxed);
        Some((report, r.seq))
    }

    /// Is test `seq` still the one running?
    fn still_running(&self, seq: u64) -> bool {
        self.0.running.lock().ok().is_some_and(|g| g.as_ref().is_some_and(|r| r.seq == seq))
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
                    if let Some((report, seq)) = t.fire(limit) {
                        // the cooperative stop: the run ends, the loop stops and drops this watchdog; a test that
                        // ended on its own after all (`Tracker::end`) is left alone
                        let deadline = Instant::now() + GRACE;
                        while Instant::now() < deadline {
                            if d.load(Ordering::Relaxed) {
                                return;
                            }
                            if !t.still_running(seq) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        // decided under the lock `Tracker::end` takes: held through the exit, so a test that ends now
                        // waits and the process leaves as the timeout it was
                        let running = t.0.running.lock();
                        if !running.as_ref().ok().is_some_and(|g| g.as_ref().is_some_and(|r| r.seq == seq)) {
                            if t.fired().is_some() {
                                return; // the stopped test ended: the run reports the timeout and stops
                            }
                            continue; // the test ended on its own: back to watching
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

#[cfg(test)]
mod tests {
    use super::*;

    fn running(t: &Tracker) {
        t.begin(Path::new("a_test.wj"), "test_a");
    }

    /// A watchdog that fired on a test that then ended without the stop error is taken back: the real outcome wins.
    #[test]
    fn a_test_that_ends_on_its_own_as_the_watchdog_fires_is_not_a_timeout() {
        let t = Tracker::default();
        running(&t);
        assert!(t.fire(Duration::ZERO).is_some());
        assert!(t.fired().is_some() && t.stop_flag().load(Ordering::Relaxed));
        t.end(false);
        assert!(t.fired().is_none(), "the test passed or failed on its own");
        assert!(!t.stop_flag().load(Ordering::Relaxed), "the next test must not start stopped");
    }

    #[test]
    fn a_test_stopped_by_the_watchdog_is_a_timeout() {
        let t = Tracker::default();
        running(&t);
        t.fire(Duration::ZERO).expect("overdue");
        t.end(true);
        let r = t.fired().expect("reported");
        assert_eq!((r.name.as_str(), r.limit_secs), ("test_a", 0));
        assert!(t.stop_flag().load(Ordering::Relaxed));
    }

    #[test]
    fn a_test_that_ended_before_the_watchdog_looked_is_not_fired_on() {
        let t = Tracker::default();
        running(&t);
        t.end(false);
        assert!(t.fire(Duration::ZERO).is_none());
        assert!(t.fired().is_none());
    }
}
