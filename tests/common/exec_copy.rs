//! Copy an executable that the test then runs.
//!
//! `fs::copy` opens the copy for writing in this process. The test binary runs tests on many threads, and any of them
//! may fork a child (`Command::spawn`) while that descriptor is open; the child holds the descriptor until its own exec
//! closes it (close-on-exec). Executing the copy in that window fails on Linux with ETXTBSY ("Text file busy", os
//! error 26), which made the tests that run a copied `wj` fail at random under a loaded runner. On Unix the copy is
//! written by a `cp` child process instead: the write descriptor never exists in this process, so no sibling thread's
//! fork can inherit it, and it is closed when `cp` exits, before the test executes the copy.
//!
//! Include with `#[path = "common/exec_copy.rs"] mod exec_copy;` (adjust the prefix for nested suites).

use std::path::Path;

/// Copy the executable `src` to `dest`, keeping its permissions, without holding a write descriptor in this process.
#[cfg(unix)]
pub fn copy_executable(src: &Path, dest: &Path) {
    let o = std::process::Command::new("cp")
        .arg(src)
        .arg(dest)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("run cp {} {}: {e}", src.display(), dest.display()));
    assert!(
        o.status.success(),
        "cp {} {}: {}",
        src.display(),
        dest.display(),
        String::from_utf8_lossy(&o.stderr)
    );
}

/// Copy the executable `src` to `dest`. Windows has no ETXTBSY: a child process inherits no handle of ours (Rust opens
/// them non-inheritable), so a plain `fs::copy` is safe.
#[cfg(not(unix))]
pub fn copy_executable(src: &Path, dest: &Path) {
    std::fs::copy(src, dest).unwrap_or_else(|e| panic!("copy {} {}: {e}", src.display(), dest.display()));
}
