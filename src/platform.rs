//! The one place the compiler crate branches on the operating system.
//!
//! Shared code calls the functions here; each OS provides a whole item with the same signature, selected by an
//! item-level `#[cfg]`. No shared function carries a `#[cfg]` statement or a `cfg!()` branch
//! (design: docs/design/platform-boundary.md; gate: scripts/ci/platform-cfg-gate.wj).

use std::path::{Path, PathBuf};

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

#[cfg(not(any(unix, windows)))]
pub fn peak_rss_bytes() -> u64 {
    0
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

// ---- files ------------------------------------------------------------------------------------------------------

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

// ---- directories ------------------------------------------------------------------------------------------------

/// The per-user cache directory from environment-style variables (pure; `get` reads one variable).
#[cfg(target_os = "macos")]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let home = get("HOME").or_else(|| get("USERPROFILE")).map(PathBuf::from);
    home.unwrap_or_else(|| PathBuf::from(".")).join("Library").join("Caches").join("windjammer")
}

#[cfg(target_os = "windows")]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let home = get("HOME").or_else(|| get("USERPROFILE")).map(PathBuf::from);
    get("LOCALAPPDATA").map(PathBuf::from).or(home).unwrap_or_else(|| PathBuf::from(".")).join("windjammer")
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn user_cache_dir(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let home = get("HOME").or_else(|| get("USERPROFILE")).map(PathBuf::from);
    get("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".cache")))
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
