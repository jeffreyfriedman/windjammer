//! The user's home directory from the password database (never `$HOME`, §3.2), and on Windows the Local AppData folder
//! from the known-folder API (never `%USERPROFILE%` or `%LOCALAPPDATA%`), and whether this process runs under
//! the macOS sandbox (§1.2: a hint that skips a local device probe known to fail; the device open stays the authority).

use std::path::PathBuf;

/// This user's Local AppData folder (`FOLDERID_LocalAppData`), from the shell's known-folder API with this process's
/// own token. Never from `%LOCALAPPDATA%` or `%USERPROFILE%` (design 3.2, 2): the stored value is
/// `%USERPROFILE%\AppData\Local`, and with a `NULL` token its expansion may use the calling process's environment, so
/// an explicit token (`TOKEN_QUERY | TOKEN_IMPERSONATE`) makes the expansion use the user's own profile. Absolute only.
#[cfg(windows)]
pub fn local_app_data() -> Option<PathBuf> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    // FOLDERID_LocalAppData {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
    let id = Guid(0xF1B3_2785, 0x6FBA, 0x4FCF, [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91]);
    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut c_void, out: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(p: *mut c_void);
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_IMPERSONATE: u32 = 0x0004;
    let mut token: *mut c_void = std::ptr::null_mut();
    // SAFETY: `token` is a valid out-parameter; the pseudo-handle from GetCurrentProcess needs no closing.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_IMPERSONATE, &mut token) } == 0 {
        return None;
    }
    let mut out: *mut u16 = std::ptr::null_mut();
    // SAFETY: `id` and `out` are valid for the call; `token` is the open token above. On success `out` is a
    // NUL-terminated wide string owned by COM, read once and freed with CoTaskMemFree (also on failure, per the docs).
    let hr = unsafe { SHGetKnownFolderPath(&id, 0, token, &mut out) };
    let path = if hr == 0 && !out.is_null() {
        let mut n = 0;
        // SAFETY: `out` is NUL-terminated, so every read before the terminator is in bounds.
        while unsafe { *out.add(n) } != 0 {
            n += 1;
        }
        let wide = unsafe { std::slice::from_raw_parts(out, n) };
        Some(PathBuf::from(std::ffi::OsString::from_wide(wide)))
    } else {
        None
    };
    unsafe {
        CoTaskMemFree(out.cast());
        CloseHandle(token);
    }
    path.filter(|p| p.is_absolute())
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
