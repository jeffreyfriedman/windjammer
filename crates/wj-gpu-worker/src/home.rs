//! The user's home directory from the password database (never `$HOME`, §3.2), and whether this process runs under
//! the macOS sandbox (§1.2: a hint that skips a local device probe known to fail; the device open stays the authority).

use std::path::PathBuf;

/// This user's home directory. Windows: the user's profile directory as `std` reports it (the system's own profile
/// answer, not a variable this crate reads), absolute only.
#[cfg(windows)]
pub fn home_dir() -> Option<PathBuf> {
    #[allow(deprecated)]
    let p = std::env::home_dir()?;
    p.is_absolute().then_some(p)
}

/// This user's home directory (`getpwuid_r`).
#[cfg(unix)]
pub fn home_dir() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: an all-zero `passwd` is a valid out-parameter; `buf` outlives the call and the read of `pw_dir`.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0 as libc::c_char; 4096];
    let r = unsafe { libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if r != 0 || out.is_null() || pw.pw_dir.is_null() {
        return None;
    }
    // SAFETY: `pw_dir` points into `buf`, NUL-terminated.
    let dir = unsafe { CStr::from_ptr(pw.pw_dir) };
    let p = PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()));
    p.is_absolute().then_some(p)
}

#[cfg(target_os = "macos")]
extern "C" {
    /// libSystem: 1 when `pid` runs under a sandbox profile (`operation` NULL, filter type 0: no particular check).
    fn sandbox_check(pid: libc::pid_t, operation: *const libc::c_char, filter_type: libc::c_int, ...) -> libc::c_int;
}

/// Does this process run under the macOS sandbox? (Elsewhere: no.)
pub fn sandboxed() -> bool {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: a query about this process; no out-parameters.
        unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
