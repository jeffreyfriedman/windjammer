//! Run code that probes with panics (the lexer reports a bad character by panicking; callers catch it) without the
//! default panic message, and without touching what other threads see.
//!
//! Never swap the process-wide hook around such a call (`take_hook`, `set_hook(silent)`, ..., `set_hook(previous)`):
//! the test binaries run hundreds of tests as threads of one process, so a swap silences every other test that
//! fails inside the window (libtest then prints no `---- name stdout ----` block for it), and two overlapping swaps
//! can leave the silent hook installed for good (the second caller saves the silent hook as "previous").
//! Public run 48549864240: six of eleven failed tests lost their output that way. One delegating hook is installed
//! once instead; it forwards to the hook that was current at that moment unless the panicking thread asked for quiet.
//! Gate: `tests/docs_truth_test.rs` (panic_hook_*).

use std::cell::Cell;
use std::sync::Once;

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Run `f` with the panic message of THIS thread suppressed (nesting is fine); other threads report as usual.
pub fn quietly<R>(f: impl FnOnce() -> R) -> R {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.with(Cell::get) {
                previous(info);
            }
        }));
    });
    let was = QUIET.with(|q| q.replace(true));
    let out = f();
    QUIET.with(|q| q.set(was));
    out
}
