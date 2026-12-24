//! The one place the compiler crate branches on the operating system.
//!
//! Shared code calls the functions here; each OS provides a whole item with the same signature, selected by an
//! item-level `#[cfg]`. No shared function carries a `#[cfg]` statement or a `cfg!()` branch
//! (design: docs/design/platform-boundary.md; gate: tests/platform_cfg_gate_test.rs).

use std::path::{Path, PathBuf};

// The OS-specific file operations the compiler and the runtime share: ONE source, compiled into both.
#[path = "../crates/windjammer-runtime/src/platform_core/mod.rs"]
mod platform_core;
pub use platform_core::sync_path;

// ---- peak resident memory ---------------------------------------------------------------------------------------

/// Peak resident set size of this process in bytes (0 when unknown). `ru_maxrss` is bytes on macOS.
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
pub fn peak_rss_bytes() -> u64 {
    peak_rss_raw()
}

/// Peak resident set size of this process in bytes (0 when unknown). `ru_maxrss` is KiB on other Unix systems.
#[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
pub fn peak_rss_bytes() -> u64 {
    peak_rss_raw() * 1024
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn peak_rss_raw() -> u64 {
    // SAFETY: getrusage fills a plain struct; the pointer is valid for the call.
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
            return 0;
        }
        ru.ru_maxrss as u64
    }
}

/// Peak working set of this process in bytes (0 when unknown): the Windows counterpart of `ru_maxrss`.
#[cfg(windows)]
pub fn peak_rss_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: the counters struct is plain data sized by `cb`; the current-process pseudo handle needs no close.
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) == 0 {
            return 0;
        }
        pmc.PeakWorkingSetSize as u64
    }
}

/// No process-memory counter on this target (not Unix-with-getrusage, not Windows: wasm32, bare targets).
#[cfg(not(any(all(unix, not(target_arch = "wasm32")), windows)))]
pub fn peak_rss_bytes() -> u64 {
    0
}

/// Current and peak resident set size of this process in bytes (0 when unknown): Linux reads VmRSS and VmHWM from
/// /proc/self/status.
#[cfg(target_os = "linux")]
pub fn rss_and_peak() -> (u64, u64) {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return (0, peak_rss_bytes());
    };
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
            .unwrap_or(0)
    };
    (field("VmRSS:"), field("VmHWM:"))
}

// mach_task_basic_info (MACH_TASK_BASIC_INFO = 20); time_value_t is two 32-bit integers.
#[cfg(target_os = "macos")]
#[repr(C)]
struct MachTaskBasicInfo {
    virtual_size: u64,
    resident_size: u64,
    resident_size_max: u64,
    user_time: [i32; 2],
    system_time: [i32; 2],
    policy: i32,
    suspend_count: i32,
}

#[cfg(target_os = "macos")]
extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
}

/// Current and peak resident set size of this process in bytes (0 when unknown): macOS asks `task_info`.
#[cfg(target_os = "macos")]
pub fn rss_and_peak() -> (u64, u64) {
    const MACH_TASK_BASIC_INFO: u32 = 20;
    let mut info = std::mem::MaybeUninit::<MachTaskBasicInfo>::zeroed();
    let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / 4) as u32;
    // SAFETY: task_info writes at most `count` 32-bit words into `info`, which is that large.
    let kr = unsafe { task_info(mach_task_self_, MACH_TASK_BASIC_INFO, info.as_mut_ptr() as *mut i32, &mut count) };
    if kr != 0 {
        return (0, peak_rss_bytes());
    }
    // SAFETY: task_info succeeded and filled the struct (it was zeroed beforehand).
    let info = unsafe { info.assume_init() };
    (info.resident_size, info.resident_size_max)
}

/// Portable fallback: only the high-water mark is known; report it for both.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn rss_and_peak() -> (u64, u64) {
    let peak = peak_rss_bytes();
    (peak, peak)
}

// ---- C library lookup -------------------------------------------------------------------------------------------

/// Libraries searched after the process image for an `extern fn` symbol. glibc keeps libm in a separate
/// `libm.so.6`. The choice is the build target's C library (`target_env`), never a runtime guess.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn extra_c_libraries() -> Vec<libloading::os::unix::Library> {
    // SAFETY: loading libm runs no user initializer code that the process does not already rely on.
    unsafe { libloading::os::unix::Library::new("libm.so.6") }.into_iter().collect()
}

/// Elsewhere on Unix (musl, macOS, BSD) the math functions live in libc or the system library, which the
/// process image already exports, so there is nothing extra to open.
#[cfg(all(unix, not(all(target_os = "linux", target_env = "gnu"))))]
pub fn extra_c_libraries() -> Vec<libloading::os::unix::Library> {
    Vec::new()
}

/// The C libraries an `extern fn` symbol is looked up in: the process image, then `extra_c_libraries`. They are opened by
/// `open` and stay open while the value lives, so an address `symbol` returns stays valid as long as the value does.
#[cfg(unix)]
pub struct CLibraries(Vec<libloading::os::unix::Library>);

/// Windows has no C library lookup yet (docs/design/platform-boundary.md, follow-up): nothing is opened.
#[cfg(not(unix))]
pub struct CLibraries;

#[cfg(unix)]
impl CLibraries {
    pub fn open() -> Self {
        CLibraries(std::iter::once(libloading::os::unix::Library::this()).chain(extra_c_libraries()).collect())
    }

    /// The address of C symbol `name` in the first library that exports it.
    pub fn symbol(&self, name: &str) -> Option<*const ()> {
        self.0.iter().find_map(|lib| {
            // SAFETY: only the address is taken; the caller calls it after checking the declared signature.
            let p = *unsafe { lib.get::<*const ()>(name.as_bytes()) }.ok()?;
            (!p.is_null()).then_some(p)
        })
    }
}

#[cfg(not(unix))]
impl CLibraries {
    pub fn open() -> Self {
        CLibraries
    }

    pub fn symbol(&self, _name: &str) -> Option<*const ()> {
        None
    }
}

// ---- files ------------------------------------------------------------------------------------------------------

/// The file name of the executable `stem` on this platform: `wj` on Unix, `wj.exe` on Windows. Every installed or
/// looked-up binary path is built from it, so an install lands where PATH lookup (and `wj doctor`) finds it.
pub fn exe_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// Make a file executable (0o755 on Unix; Windows decides by extension, so nothing to do).
#[cfg(unix)]
pub fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
pub fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Restrict a directory to its owner (0o700 on Unix; best effort, errors ignored).
#[cfg(unix)]
pub fn restrict_dir_to_owner(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
pub fn restrict_dir_to_owner(_path: &Path) {}

/// Flush a freshly written file and, on Linux, its directory entry, so the output survives a crash. The file is
/// closed on return.
#[cfg(target_os = "linux")]
pub fn finish_write(file: std::fs::File, path: &Path) -> std::io::Result<()> {
    file.sync_all()?;
    drop(file);
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn finish_write(file: std::fs::File, _path: &Path) -> std::io::Result<()> {
    drop(file);
    Ok(())
}

/// Fold a path key to the filesystem's case rule: Windows is case-insensitive, macOS/Linux are case-sensitive.
#[cfg(target_os = "windows")]
pub fn path_key_case(key: String) -> String {
    key.to_lowercase()
}

#[cfg(not(target_os = "windows"))]
pub fn path_key_case(key: String) -> String {
    key
}

// ---- paths ------------------------------------------------------------------------------------------------------

/// `canonicalize` on Windows returns the verbatim form `\\?\C:\dir`. In that form `/` is not a separator and `..` is
/// not resolved, so a `/`-separated relative path joined onto it names nothing, and child processes get it as is. A
/// drive-letter path drops the prefix; a UNC share (`\\?\UNC\host\share`) and every other path stay as they are. No
/// absolute Unix path starts with the prefix, so the function is the same on every OS (and testable on each).
pub fn plain_path(p: PathBuf) -> PathBuf {
    let text = p.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest)
            if rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && rest.get(1..3) == Some(r":\") =>
        {
            PathBuf::from(rest)
        }
        _ => p,
    }
}

/// A path argument in the form git can read. Git for Windows reads neither verbatim form `canonicalize` returns: a
/// drive path `\\?\C:\dir` becomes `C:\dir` and a share `\\?\UNC\host\share\dir` becomes `\\host\share\dir`; every
/// other argument (a url, an option, a revision, a plain path) is returned as it is. Works on the UTF-16 units of the
/// argument, so a name that is not valid Unicode survives. Used by the git module for every argument and working
/// directory.
#[cfg(windows)]
pub fn git_arg(arg: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let units: Vec<u16> = arg.encode_wide().collect();
    let ascii = |u: u16| u8::try_from(u).ok();
    let Some(rest) = units.strip_prefix(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16][..]) else {
        return arg.to_os_string();
    };
    if rest.len() >= 3 && ascii(rest[0]).is_some_and(|c| c.is_ascii_alphabetic()) && rest[1] == b':' as u16 && rest[2] == b'\\' as u16 {
        return std::ffi::OsString::from_wide(rest);
    }
    let is_unc = rest.len() >= 4 && rest[..3].iter().zip(*b"UNC").all(|(u, c)| ascii(*u).is_some_and(|b| b.eq_ignore_ascii_case(&c))) && rest[3] == b'\\' as u16;
    if is_unc {
        let mut out = vec![b'\\' as u16, b'\\' as u16];
        out.extend_from_slice(&rest[4..]);
        return std::ffi::OsString::from_wide(&out);
    }
    arg.to_os_string()
}

/// A path argument for git: the identity off Windows (see the Windows arm).
#[cfg(not(windows))]
pub fn git_arg(arg: &std::ffi::OsStr) -> std::ffi::OsString {
    arg.to_os_string()
}

// ---- directories ------------------------------------------------------------------------------------------------

/// The user's home directory from environment-style variables (`HOME`, else `USERPROFILE`); every OS arm of
/// [`user_cache_dir`] starts from it.
fn home_from(get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    get("HOME").or_else(|| get("USERPROFILE")).map(PathBuf::from)
}

/// The per-user cache directory from environment-style variables (pure; `get` reads one variable).
#[cfg(target_os = "macos")]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    home_from(get).unwrap_or_else(|| PathBuf::from(".")).join("Library").join("Caches").join("windjammer")
}

#[cfg(target_os = "windows")]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    get("LOCALAPPDATA").map(PathBuf::from).or(home_from(get)).unwrap_or_else(|| PathBuf::from(".")).join("windjammer")
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    get("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home_from(get).map(|h| h.join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("windjammer")
}

/// Free bytes on the filesystem holding `path` (an existing path), or `None` when unknown.
#[cfg(unix)]
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    let output = std::process::Command::new("df").args(["-Pk"]).arg(path).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Filesystem 1024-blocks Used Available Capacity Mounted on
    let line = stdout.lines().nth(1)?;
    let avail_kib: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kib.saturating_mul(1024))
}

#[cfg(target_os = "windows")]
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-Item -LiteralPath '{}').PSDrive.Free", path.display())])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn free_disk_bytes(_path: &Path) -> Option<u64> {
    None
}

// ---- phase counters ---------------------------------------------------------------------------------------------

/// Retired-instruction counter of this process (`proc_pid_rusage`), macOS only.
#[cfg(target_os = "macos")]
pub fn instructions_retired() -> Option<u64> {
    // SAFETY: `info` is a zeroed `rusage_info_v4`, the buffer `RUSAGE_INFO_V4` asks the kernel to fill.
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::proc_pid_rusage(std::process::id() as i32, libc::RUSAGE_INFO_V4, &mut info as *mut _ as *mut libc::rusage_info_t)
    };
    (r == 0).then_some(info.ri_instructions)
}

#[cfg(not(target_os = "macos"))]
pub fn instructions_retired() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_path_drops_the_verbatim_prefix_of_a_drive_path_only() {
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\C:\work\proj")),
            PathBuf::from(r"C:\work\proj")
        );
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\d:\x")),
            PathBuf::from(r"d:\x")
        );
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\UNC\host\share\proj")),
            PathBuf::from(r"\\?\UNC\host\share\proj")
        );
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\C:")),
            PathBuf::from(r"\\?\C:")
        );
        assert_eq!(
            plain_path(PathBuf::from("/usr/lib")),
            PathBuf::from("/usr/lib")
        );
        assert_eq!(
            plain_path(PathBuf::from(r"C:\work")),
            PathBuf::from(r"C:\work")
        );
    }

    #[test]
    fn plain_path_never_slices_inside_a_utf8_character() {
        // A letter followed by a 3- or 4-byte character: byte 3 falls inside it (this used to panic).
        for s in [
            r"\\?\C€rest",
            r"\\?\C😀rest",
            r"\\?\Ä:\x",
            r"\\?\€:\x",
            r"\\?\é",
            r"\\?\",
        ] {
            assert_eq!(plain_path(PathBuf::from(s)), PathBuf::from(s), "{s}");
        }
        assert_eq!(
            plain_path(PathBuf::from(r"\\?\C:\Ä€")),
            PathBuf::from(r"C:\Ä€")
        );
    }
}
