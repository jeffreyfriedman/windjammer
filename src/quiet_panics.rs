//! Run code that probes with panics (the lexer reports a bad character by panicking; callers catch it) without the
//! default panic message, and without touching what other threads see.
//!
//! Never swap the process-wide hook around such a call (`take_hook`, `set_hook(silent)`, ..., `set_hook(previous)`):
//! the test binaries run hundreds of tests as threads of one process, so a swap silences every other test that
//! fails inside the window (libtest then prints no `---- name stdout ----` block for it), and two overlapping swaps
//! can leave the silent hook installed for good (the second caller saves the silent hook as "previous").
//! Public run 48549864240: six of eleven failed tests lost their output that way. One delegating hook is installed
//! once instead; it forwards to the hook that was current at that moment unless the panicking thread asked for quiet.
//! The quiet threads are a set of thread ids behind one lock (never held while the caller's code runs), not a
//! `thread_local!`: the architecture ratchet allows no new thread-local state.
//! Gate: `tests/docs_truth_test.rs` (panic_hook_*).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, Once};
use std::thread::ThreadId;

/// The threads that asked for quiet, with how deeply each has nested (`quietly` inside `quietly`).
static QUIET: Mutex<Option<HashMap<ThreadId, usize>>> = Mutex::new(None);

fn quiet_threads() -> MutexGuard<'static, Option<HashMap<ThreadId, usize>>> {
    // A panic inside the hook must not wedge every later panic: take the data of a poisoned lock.
    QUIET.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn enter(id: ThreadId) {
    *quiet_threads().get_or_insert_with(HashMap::new).entry(id).or_insert(0) += 1;
}

fn leave(id: ThreadId) {
    let mut guard = quiet_threads();
    if let Some(map) = guard.as_mut() {
        if let Some(depth) = map.get_mut(&id) {
            *depth -= 1;
            if *depth == 0 {
                map.remove(&id);
            }
        }
    }
}

fn is_quiet(id: ThreadId) -> bool {
    quiet_threads().as_ref().is_some_and(|map| map.contains_key(&id))
}

/// Leaves quiet mode when dropped, so the thread is not left silent when `f` unwinds.
struct Quiet(ThreadId);

impl Drop for Quiet {
    fn drop(&mut self) {
        leave(self.0);
    }
}

/// Run `f` with the panic message of THIS thread suppressed (nesting is fine); other threads report as usual.
pub fn quietly<R>(f: impl FnOnce() -> R) -> R {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !is_quiet(std::thread::current().id()) {
                previous(info);
            }
        }));
    });
    let id = std::thread::current().id();
    enter(id);
    let _quiet = Quiet(id);
    f()
}
