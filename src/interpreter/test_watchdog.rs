//! `wj test --interpret --timeout SECS`: a watchdog thread that knows which test is running. A test still running after
//! the limit stops the whole run with exit status 124 (the status of `wj run --limits`), naming the test and its file,
//! so a hang never ends a run in silence. The tracker is handed to the test loop (`runner.rs`); it is never a static.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Exit status of a run stopped by `--timeout` (as `wj run --limits`).
pub const TIMEOUT_EXIT: i32 = 124;

struct Running {
    file: PathBuf,
    name: String,
    started: Instant,
}

/// Marks the test that is running (cheap to clone; shared with the watchdog thread).
#[derive(Clone, Default)]
pub struct Tracker(Arc<Mutex<Option<Running>>>);

impl Tracker {
    /// `name` in `file` starts now.
    pub fn begin(&self, file: &Path, name: &str) {
        if let Ok(mut g) = self.0.lock() {
            *g = Some(Running { file: file.to_path_buf(), name: name.to_string(), started: Instant::now() });
        }
    }

    /// No test is running.
    pub fn end(&self) {
        if let Ok(mut g) = self.0.lock() {
            *g = None;
        }
    }

    /// The report of a test that has run for `limit` or longer, if one has.
    fn overdue(&self, limit: Duration) -> Option<(String, String)> {
        let g = self.0.lock().ok()?;
        let r = g.as_ref()?;
        let secs = limit.as_secs();
        (r.started.elapsed() >= limit).then(|| {
            (
                format!("test {} ... TIMEOUT", r.name),
                format!(
                    "error: test `{}` in {} still running after {secs}s: the run was stopped by --timeout {secs} [test.timeout]",
                    r.name,
                    r.file.display()
                ),
            )
        })
    }
}

/// The watchdog thread; dropping it stops the thread.
pub struct Watchdog {
    tracker: Tracker,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watchdog {
    /// Watch every test begun on the returned tracker against `limit`.
    pub fn start(limit: Duration) -> Watchdog {
        let tracker = Tracker::default();
        let done = Arc::new(AtomicBool::new(false));
        let (t, d) = (tracker.clone(), done.clone());
        let tick = (limit / 20).clamp(Duration::from_millis(5), Duration::from_millis(100));
        let thread = std::thread::Builder::new()
            .name("wj-test-watchdog".into())
            .spawn(move || {
                while !d.load(Ordering::Relaxed) {
                    if let Some((line, error)) = t.overdue(limit) {
                        use std::io::Write;
                        println!("{line}");
                        let _ = std::io::stdout().flush();
                        eprintln!("{error}");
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
