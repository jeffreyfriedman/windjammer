//! The build pipeline's narration (progress lines, warnings, developer traces), quiet per build.
//!
//! The pipeline narrates with [`nprintln!`](crate::nprintln) and its siblings, never with the `print!` family
//! directly. They print exactly as `println!` does, unless the current thread is inside [`quietly`]: then they print
//! nothing. An in-process build (`wj check` and `wj run --interpret` generate the program the way `wj build` does, to
//! predict what rustc will say) runs quietly, so its narration never reaches the program's output and nothing else in
//! the process is touched: another thread printing at the same time (a concurrent test's result line) is unaffected.
//! This replaced pointing the process's descriptors 1 and 2 at the null device for the length of the build, which
//! silenced every thread of the process, not the build.
//!
//! Quiet is a property of the thread. Work the pipeline hands to other threads carries it: a parallel section maps
//! through [`carried`] (or captures [`current`] and runs each item through [`Narration::within`]); gate:
//! `tests/build_narration_is_per_build_test.rs`. A panic inside a quiet build prints no message either.

use std::cell::Cell;

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Is narration on this thread silenced?
pub fn is_quiet() -> bool {
    QUIET.with(Cell::get)
}

/// Run `f` with this thread's narration (and the message of a panic inside it) silenced; restored afterwards, also
/// when `f` panics.
pub fn quietly<T>(f: impl FnOnce() -> T) -> T {
    current_with(true).within(f)
}

/// This thread's narration state, to carry into work on other threads.
pub fn current() -> Narration {
    Narration { quiet: is_quiet() }
}

fn current_with(quiet: bool) -> Narration {
    Narration { quiet }
}

/// `f` run with the caller's narration state, on whatever thread calls it: the form for a parallel section, as in
/// `.into_par_iter().map(crate::narration::carried(|i: usize| ...))`.
pub fn carried<A, T>(f: impl Fn(A) -> T + Send + Sync) -> impl Fn(A) -> T + Send + Sync {
    let state = current();
    move |a| state.within(|| f(a))
}

/// A narration state captured on one thread, applied on another.
#[derive(Clone, Copy, Debug)]
pub struct Narration {
    quiet: bool,
}

impl Narration {
    /// Run `f` on this thread with the captured state, then restore this thread's own.
    pub fn within<T>(self, f: impl FnOnce() -> T) -> T {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                QUIET.with(|q| q.set(self.0));
            }
        }
        if self.quiet {
            quiet_panics();
        }
        let _restore = Restore(QUIET.with(|q| q.replace(self.quiet)));
        f()
    }
}

/// Install, once, a panic hook that leaves out the message of a panic on a quiet thread and otherwise defers to the
/// hook that was in place.
fn quiet_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !is_quiet() {
                previous(info);
            }
        }));
    });
}

/// `print!` unless this thread's narration is silenced ([`quietly`]).
#[macro_export]
macro_rules! nprint {
    ($($arg:tt)*) => {
        if !$crate::narration::is_quiet() {
            ::std::print!($($arg)*);
        }
    };
}

/// `println!` unless this thread's narration is silenced ([`quietly`]).
#[macro_export]
macro_rules! nprintln {
    ($($arg:tt)*) => {
        if !$crate::narration::is_quiet() {
            ::std::println!($($arg)*);
        }
    };
}

/// `eprint!` unless this thread's narration is silenced ([`quietly`]).
#[macro_export]
macro_rules! neprint {
    ($($arg:tt)*) => {
        if !$crate::narration::is_quiet() {
            ::std::eprint!($($arg)*);
        }
    };
}

/// `eprintln!` unless this thread's narration is silenced ([`quietly`]).
#[macro_export]
macro_rules! neprintln {
    ($($arg:tt)*) => {
        if !$crate::narration::is_quiet() {
            ::std::eprintln!($($arg)*);
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_is_scoped_to_the_call_and_restored_after_a_panic() {
        assert!(!is_quiet());
        quietly(|| assert!(is_quiet()));
        assert!(!is_quiet());
        let _ = std::panic::catch_unwind(|| quietly(|| panic!("inside")));
        assert!(!is_quiet());
    }

    #[test]
    fn a_captured_state_carries_to_another_thread_and_no_further() {
        let state = quietly(current);
        let seen = std::thread::spawn(move || (is_quiet(), state.within(is_quiet), is_quiet()))
            .join()
            .unwrap();
        assert_eq!(seen, (false, true, false));
    }
}
