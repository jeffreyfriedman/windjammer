//! The spool's file primitives where there are no directory descriptors, FIFOs or `flock` (Windows), on `std` alone.
//! It offers exactly the API of `spool.rs` and keeps every property that file's callers rely on:
//!
//! - A directory the worker opened is held open without delete sharing, so it cannot be renamed or replaced while
//!   the worker serves (the Windows twin of reaching every file relative to a descriptor, T2/S2). Every path used
//!   afterwards is therefore under the directory that was checked at open.
//! - A job file is opened without following a link (`FILE_FLAG_OPEN_REPARSE_POINT`), and must be a regular file with
//!   one link (`GetFileInformationByHandleEx`, on the open handle), within the size cap (S1, T3, T5). Ownership is not
//!   checked: the spool lives under the user's profile, whose ACL admits this user alone.
//! - A bell is a small regular file. A listener holds it open for reading and writing; "somebody listens" is an
//!   exclusive open failing with a sharing violation, and a ring writes one byte into it only then (S3: a file nobody
//!   listens on is never written). The listener sees a ring as a non-empty file and empties it.
//! - The worker lock is a file opened with no sharing at all.
//!
//! Only the few calls that differ by platform are in `sys`. On unix this file is compiled (never used) so the bulk of
//! it is type-checked and its tests run on every development machine; there the shims use the closest unix
//! behavior (`O_NOFOLLOW`, `st_nlink`), but the bell and lock semantics need Windows share modes.


pub use crate::spool_common::Refused;
pub use crate::spool_common::{valid_client, valid_name};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The platform calls: every `cfg` of this file's code is here, each a whole item per OS with one signature (tests
/// that need a Windows-only tool, such as `mklink`, are also gated).
mod sys {
    use std::fs::{File, Metadata, OpenOptions};
    use std::io;

    /// Share read, write and delete / read and write (no delete) / nothing.
    pub const SHARE_ALL: u32 = 7;
    pub const SHARE_RW: u32 = 3;
    pub const SHARE_NONE: u32 = 0;

    #[cfg(windows)]
    pub fn share(o: &mut OpenOptions, mode: u32) {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(mode);
    }
    #[cfg(not(windows))]
    pub fn share(_: &mut OpenOptions, _: u32) {}

    /// Open the entry itself, never what a link points to.
    #[cfg(windows)]
    pub fn no_follow(o: &mut OpenOptions) {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(not(windows))]
    pub fn no_follow(o: &mut OpenOptions) {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW);
    }

    /// Additionally allow opening a directory.
    #[cfg(windows)]
    pub fn dir_semantics(o: &mut OpenOptions) {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(0x0200_0000 | 0x0020_0000); // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(not(windows))]
    pub fn dir_semantics(o: &mut OpenOptions) {
        no_follow(o);
    }

    /// A reparse point (symlink, junction, mount point) rather than a plain entry.
    #[cfg(windows)]
    pub fn is_reparse(md: &Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        md.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    pub fn is_reparse(md: &Metadata) -> bool {
        md.file_type().is_symlink()
    }

    /// The number of hard links of an open file, from the handle itself: `GetFileInformationByHandleEx` with
    /// `FileStandardInfo` (class 1) fills a `FILE_STANDARD_INFO`, whose `NumberOfLinks` is the file's current count
    /// of directory entries, read from the file object the handle refers to, so a link made after the handle was
    /// opened is counted. The struct is `AllocationSize: i64, EndOfFile: i64, NumberOfLinks: u32, DeletePending: u8,
    /// Directory: u8` (24 bytes with padding). An error from the call is returned, never read as "one link".
    #[cfg(windows)]
    pub fn links(f: &File) -> io::Result<u32> {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        const FILE_STANDARD_INFO_CLASS: i32 = 1;
        #[repr(C)]
        #[derive(Default)]
        struct FileStandardInfo {
            allocation_size: i64,
            end_of_file: i64,
            number_of_links: u32,
            delete_pending: u8,
            directory: u8,
        }
        extern "system" {
            fn GetFileInformationByHandleEx(h: *mut c_void, class: i32, info: *mut c_void, size: u32) -> i32;
        }
        let mut info = FileStandardInfo::default();
        // SAFETY: `f` is an open file handle and `info` a correctly laid-out out-parameter of the stated size.
        let ok = unsafe { GetFileInformationByHandleEx(f.as_raw_handle().cast(), FILE_STANDARD_INFO_CLASS, (&mut info as *mut FileStandardInfo).cast(), std::mem::size_of::<FileStandardInfo>() as u32) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.number_of_links)
    }
    #[cfg(not(windows))]
    pub fn links(f: &File) -> io::Result<u32> {
        use std::os::unix::fs::MetadataExt;
        Ok(f.metadata()?.nlink() as u32)
    }

    /// An open that failed because another handle holds the file (ERROR_SHARING_VIOLATION).
    #[cfg(windows)]
    pub fn sharing_violation(e: &io::Error) -> bool {
        e.raw_os_error() == Some(32)
    }
    /// An open that failed because another handle holds the file: never, without share modes.
    #[cfg(not(windows))]
    pub fn sharing_violation(e: &io::Error) -> bool {
        let _ = e;
        false
    }
}

/// An open directory (held, so it cannot be swapped) or file, with the path it was opened at.
#[derive(Debug)]
pub struct Fd {
    path: PathBuf,
    file: File,
}

fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// Windows resolves `con`, `nul`, `com1` and the like as devices whatever the extension (`con.txt`), so a name whose
/// stem (the text before the first dot) is one is refused, in any case (defense in depth: the name grammar excludes
/// them, and a handle-relative open would not parse them as devices).
fn dos_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_lowercase();
    let digit = |s: &str, p: &str| s.strip_prefix(p).is_some_and(|d| d.len() == 1 && matches!(d.as_bytes()[0], b'1'..=b'9'));
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$") || digit(&stem, "com") || digit(&stem, "lpt")
}

/// A spool entry's path: `name` must be one plain path component, and not a DOS device name.
fn entry(dir: &Fd, name: &str) -> io::Result<PathBuf> {
    // Windows strips a trailing dot or space when it resolves a name, so `a.` would be `a`: refused, like non-ASCII
    // (no case-folding or normalization surprises)
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']) || dos_device(name) || !name.is_ascii() || name.ends_with(['.', ' ']) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(dir.path.join(name))
}

/// Is `root` free of links: an absolute path with no `.` or `..`, none of whose components is a reparse point (a
/// symlink, junction or mount point)? Each prefix is looked at itself (`symlink_metadata`, which does not follow the
/// last component), so a link anywhere in the path is refused, including one whose name looks like an 8.3 short name
/// (`JUNC~1`), while a real 8.3 name of a plain directory, mixed separators, the verbatim prefix and letter case are
/// accepted (design 2.1): no text is compared.
pub fn is_canonical(root: &Path) -> io::Result<bool> {
    use std::path::Component;
    let mut at = PathBuf::new();
    for c in root.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => at.push(c.as_os_str()),
            Component::CurDir | Component::ParentDir => return Ok(false),
            Component::Normal(n) => {
                at.push(n);
                if sys::is_reparse(&std::fs::symlink_metadata(&at)?) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Open the directory at `p` and hold it without delete sharing; not a link.
fn open_dir_handle(p: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    sys::share(&mut o, sys::SHARE_RW);
    sys::dir_semantics(&mut o);
    let f = o.open(p)?;
    let md = f.metadata()?;
    if sys::is_reparse(&md) || !md.is_dir() {
        return Err(bad("not a directory"));
    }
    Ok(f)
}

/// Open a directory by path (startup only): not a link, a directory.
pub fn open_dir(p: &Path) -> io::Result<Fd> {
    Ok(Fd { path: p.to_path_buf(), file: open_dir_handle(p)? })
}

/// Open (creating if missing) the subdirectory `name` of `dir`.
pub fn open_subdir(dir: &Fd, name: &str) -> io::Result<Fd> {
    let path = entry(dir, name)?;
    match std::fs::create_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    Ok(Fd { file: open_dir_handle(&path)?, path })
}

/// The names in a directory (sorted; `.`-prefixed names left out).
pub fn list(dir: &Fd) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for e in std::fs::read_dir(&dir.path)? {
        if let Ok(s) = e?.file_name().into_string() {
            if !s.starts_with('.') {
                names.push(s);
            }
        }
    }
    names.sort();
    Ok(names)
}

/// Open `path` for reading without following a link, sharing everything (so it can be removed while open).
fn open_entry(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    sys::share(&mut o, sys::SHARE_ALL);
    sys::no_follow(&mut o);
    o.open(path)
}

/// Remove whatever is at `path`: a file, a link, or an empty directory (never what a link points to).
fn remove_any(path: &Path) {
    if std::fs::remove_file(path).is_err() {
        let _ = std::fs::remove_dir(path);
    }
}

/// Read all of an open file whose size is `len`; `None` when it shrank or grew meanwhile.
fn read_exact_len(f: &File, len: u64) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(len as usize);
    f.take(len + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 == len).then_some(out)
}

/// Read a job file into private memory and remove it (T3, T12). `Ok(Err(..))`: refused (and removed). A file that
/// cannot be opened or read (held by another process, a directory) is refused too: nothing is ever read through it.
/// `Err`: the file was absent (`NotFound`), for a caller that polls for one.
pub fn take_file(dir: &Fd, name: &str, max: u64) -> io::Result<Result<Vec<u8>, Refused>> {
    let path = entry(dir, name)?;
    let verdict = match open_entry(&path) {
        Ok(f) => (|| {
            let md = f.metadata().map_err(|_| Refused::NotAJobFile)?;
            if sys::is_reparse(&md) || !md.is_file() || sys::links(&f).map_or(true, |n| n != 1) {
                return Err(Refused::NotAJobFile);
            }
            if md.len() > max {
                return Err(Refused::TooBig);
            }
            read_exact_len(&f, md.len()).ok_or(Refused::NotAJobFile)
        })(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
        Err(_) => Err(Refused::NotAJobFile),
    };
    // whatever it was, it leaves the queue (the handle above is closed)
    remove_any(&path);
    Ok(verdict)
}

/// Read the small regular file `dir/name` (at most `max` bytes), not through a link. Nothing is removed.
pub fn read_small(dir: &Fd, name: &str, max: u64) -> io::Result<Vec<u8>> {
    let f = open_entry(&entry(dir, name)?)?;
    let md = f.metadata()?;
    if sys::is_reparse(&md) || !md.is_file() || md.len() > max {
        return Err(bad("not a small regular file"));
    }
    read_exact_len(&f, md.len()).ok_or_else(|| bad("unreadable or changed while read"))
}

/// Write `bytes` as `dir/name`, atomically: a new temporary file (created new, never followed), then a rename (T3, T8).
pub fn write_file(dir: &Fd, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dst = entry(dir, name)?;
    let tmp = entry(dir, &format!(".{name}.tmp"))?;
    let create = || {
        let mut o = OpenOptions::new();
        o.write(true).create_new(true);
        sys::no_follow(&mut o);
        o.open(&tmp)
    };
    let mut f = match create() {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&tmp);
            create()?
        }
        r => r?,
    };
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, &dst) {
        // e.g. the destination is a directory: nothing is replaced, the temporary goes
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Remove `dir/name` (missing is fine).
pub fn remove(dir: &Fd, name: &str) {
    if let Ok(p) = entry(dir, name) {
        let _ = std::fs::remove_file(p);
    }
}

/// Is anybody listening on the bell `dir/name`? An exclusive open fails with a sharing violation exactly when some
/// handle holds the file. A missing bell: no. Writes nothing.
pub fn alive(dir: &Fd, name: &str) -> bool {
    let Ok(path) = entry(dir, name) else { return false };
    // Another client's own exclusive probe also shows as a sharing violation for a moment, so "held" needs the
    // violation on every one of a few probes a millisecond apart; a real listener holds the file through all of them.
    for i in 0..3 {
        let mut o = OpenOptions::new();
        o.read(true);
        sys::share(&mut o, sys::SHARE_NONE);
        sys::no_follow(&mut o);
        match o.open(&path) {
            Err(e) if sys::sharing_violation(&e) => {}
            _ => return false,
        }
        if i < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    true
}

/// Retry an open that lost a race with a momentary exclusive probe (`alive`): a few milliseconds at most.
fn open_shared(path: &Path, write: bool) -> io::Result<File> {
    let mut tries = 0;
    loop {
        let mut o = OpenOptions::new();
        o.read(true).write(write);
        sys::share(&mut o, sys::SHARE_ALL);
        sys::no_follow(&mut o);
        match o.open(path) {
            Err(e) if sys::sharing_violation(&e) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            r => return r,
        }
    }
}

fn regular(f: &File) -> io::Result<()> {
    let md = f.metadata()?;
    if sys::is_reparse(&md) || !md.is_file() {
        return Err(bad("a bell that is not a regular file"));
    }
    Ok(())
}

/// Ring the bell `dir/name` once, without blocking: `Ok(false)` when nobody listens or it is missing. A file nobody
/// holds open is left alone (T8).
pub fn ring(dir: &Fd, name: &str) -> io::Result<bool> {
    let path = entry(dir, name)?;
    if !alive(dir, name) {
        return Ok(false);
    }
    let mut f = match open_shared(&path, true) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    regular(&f)?;
    if sys::links(&f)? != 1 {
        return Err(bad("a bell with more than one link"));
    }
    // a bell that is already non-empty holds a pending wake
    let _ = f.write_all(b"!");
    Ok(true)
}

/// Make the bell `dir/name` if missing; refuse anything else there.
pub fn make_fifo(dir: &Fd, name: &str) -> io::Result<()> {
    let path = entry(dir, name)?;
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let md = std::fs::symlink_metadata(&path)?;
    if sys::is_reparse(&md) || !md.is_file() {
        return Err(bad("a bell that is not a regular file"));
    }
    Ok(())
}

/// Open the bell `dir/name` for listening: read and write, held until dropped.
pub fn listen(dir: &Fd, name: &str) -> io::Result<Fd> {
    let path = entry(dir, name)?;
    let file = open_shared(&path, true)?;
    regular(&file)?;
    Ok(Fd { path, file })
}

/// Wait up to `ms` for a ring on `fd`, then empty it. `true`: rung.
pub fn wait(fd: &Fd, ms: i32) -> bool {
    let start = Instant::now();
    let end = start + Duration::from_millis(ms.max(0) as u64);
    loop {
        if fd.file.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
            let _ = fd.file.set_len(0);
            return true;
        }
        let now = Instant::now();
        if now >= end {
            return false;
        }
        // quick while a round trip is likely in flight, gentle when idle
        let step = if now.duration_since(start) < Duration::from_millis(100) { 1 } else { 10 };
        std::thread::sleep(Duration::from_millis(step).min(end - now));
    }
}

/// Take the worker lock (a file opened with no sharing, not blocking): `Ok(None)` when another worker holds it.
pub fn lock(dir: &Fd, name: &str) -> io::Result<Option<Fd>> {
    let path = entry(dir, name)?;
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    sys::share(&mut o, sys::SHARE_NONE);
    sys::no_follow(&mut o);
    match o.open(&path) {
        Ok(file) => {
            if !file.metadata().is_ok_and(|m| m.is_file() && !sys::is_reparse(&m)) {
                return Err(bad("a lock that is not a regular file"));
            }
            Ok(Some(Fd { path, file }))
        }
        Err(e) if sys::sharing_violation(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> (PathBuf, Fd) {
        let p = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("wjsp-{tag}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
        std::fs::create_dir_all(&p).unwrap();
        let d = open_dir(&p).unwrap();
        (p, d)
    }

    #[test]
    fn a_written_job_is_taken_once_and_leaves_the_queue() {
        let (p, d) = dir("take");
        write_file(&d, "a-1.job", b"hello").unwrap();
        assert_eq!(list(&d).unwrap(), vec!["a-1.job".to_string()]);
        assert_eq!(take_file(&d, "a-1.job", 100).unwrap(), Ok(b"hello".to_vec()));
        assert!(!p.join("a-1.job").exists());
        assert_eq!(take_file(&d, "a-1.job", 100).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn too_big_and_hard_linked_and_directory_entries_are_refused_and_removed() {
        let (p, d) = dir("refuse");
        write_file(&d, "big-1.job", &[0u8; 64]).unwrap();
        assert_eq!(take_file(&d, "big-1.job", 10).unwrap(), Err(Refused::TooBig));
        assert!(!p.join("big-1.job").exists());
        std::fs::write(p.join("secret"), b"x").unwrap();
        std::fs::hard_link(p.join("secret"), p.join("evil-1.job")).unwrap();
        assert_eq!(take_file(&d, "evil-1.job", 10).unwrap(), Err(Refused::NotAJobFile));
        assert!(p.join("secret").exists(), "the link target is untouched");
        std::fs::create_dir(p.join("dir-1.job")).unwrap();
        assert_eq!(take_file(&d, "dir-1.job", 10).unwrap(), Err(Refused::NotAJobFile));
        assert!(!p.join("dir-1.job").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_entry_is_refused_and_its_target_never_read() {
        let (p, d) = dir("link");
        std::fs::write(p.join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(p.join("secret"), p.join("evil-1.job")).unwrap();
        assert_eq!(take_file(&d, "evil-1.job", 10).unwrap(), Err(Refused::NotAJobFile));
        assert!(read_small(&d, "evil-1.job", 10).is_err());
        assert!(p.join("secret").exists());
        std::os::unix::fs::symlink(&p, p.join("alias")).unwrap();
        assert!(open_dir(&p.join("alias")).is_err());
    }

    #[test]
    fn writing_over_a_directory_fails_and_leaves_no_temporary() {
        let (p, d) = dir("overdir");
        std::fs::create_dir(p.join("x-1.res")).unwrap();
        assert!(write_file(&d, "x-1.res", b"data").is_err());
        assert!(p.join("x-1.res").is_dir());
        assert_eq!(list(&d).unwrap(), vec!["x-1.res".to_string()]);
    }

    #[test]
    fn entry_names_cannot_leave_the_directory() {
        let (_p, d) = dir("names");
        for n in ["../x", "a/b", "a\\b", "..", "", "c:x", "a.", "a ", "caf\u{e9}-1.job"] {
            assert!(write_file(&d, n, b"").is_err(), "{n}");
        }
    }

    #[test]
    fn subdirectories_are_created_once_and_read_small_caps_its_size() {
        let (_p, d) = dir("sub");
        let a = open_subdir(&d, "in").unwrap();
        let _b = open_subdir(&d, "in").unwrap();
        write_file(&a, "status", b"version=1\n").unwrap();
        assert_eq!(read_small(&a, "status", 100).unwrap(), b"version=1\n");
        assert!(read_small(&a, "status", 3).is_err());
        assert_eq!(read_small(&a, "missing", 3).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn dos_device_names_are_refused_with_any_extension_and_case() {
        let (_p, d) = dir("dos");
        for n in ["con", "CON", "nul.job", "Aux.txt", "prn.a.b", "com1", "COM9.res", "lpt3.job", "conin$", "clock$.x"] {
            assert!(write_file(&d, n, b"").is_err(), "{n} accepted");
        }
        for n in ["com0", "com10", "lpt0", "console-1.job", "a-1.job", ".con.tmp", "cona", "in"] {
            assert!(!dos_device(n), "{n} refused");
        }
    }

    /// A held bell, a second hard link to it, and the open file the ring would check.
    fn linked_bell(tag: &str) -> (PathBuf, Fd, Fd) {
        let (p, d) = dir(tag);
        make_fifo(&d, "victim.bell").unwrap();
        let l = listen(&d, "victim.bell").unwrap();
        std::fs::hard_link(p.join("victim.bell"), p.join("other")).unwrap();
        (p, d, l)
    }

    /// Unix: there is no share-mode listener here, so `alive` need not hold; test the link count the ring reads, and
    /// the refusal whenever the bell is alive.
    #[cfg(unix)]
    #[test]
    fn a_bell_with_a_second_link_is_not_written() {
        let (p, d, _l) = linked_bell("ringlink");
        let f = open_entry(&p.join("victim.bell")).unwrap();
        assert_eq!(sys::links(&f).unwrap(), 2);
        if alive(&d, "victim.bell") {
            assert!(ring(&d, "victim.bell").is_err());
            assert_eq!(std::fs::read(p.join("victim.bell")).unwrap().len(), 0, "a linked bell was written");
        }
    }

    /// Windows: the listener's share mode makes the bell alive, so the ring must get as far as the link check. The
    /// count comes from `sys::links`, which asks the open handle (`GetFileInformationByHandleEx`, `FileStandardInfo`,
    /// field `NumberOfLinks`), so a link made after the listener opened is counted. The ring has to refuse, and write
    /// nothing. The messages carry each value so a red run says which step failed.
    #[cfg(windows)]
    #[test]
    fn a_bell_with_a_second_link_is_not_written() {
        let (p, d, _l) = linked_bell("ringlink");
        assert!(alive(&d, "victim.bell"), "a held bell is alive on Windows");
        let f = open_entry(&p.join("victim.bell")).expect("open the linked bell");
        assert_eq!(sys::links(&f).expect("link count"), 2, "link count of the second handle");
        let rung = ring(&d, "victim.bell");
        assert!(rung.is_err(), "ring on a bell with 2 links returned {rung:?}");
        assert_eq!(std::fs::read(p.join("victim.bell")).unwrap().len(), 0, "a linked bell was written");
    }

    /// A link at any component, not only the last, makes the root not canonical; `..` too.
    #[cfg(unix)]
    #[test]
    fn a_link_anywhere_in_the_root_is_refused() {
        let (p, _d) = dir("walk");
        std::fs::create_dir_all(p.join("real").join("windjammer").join("gpu-worker")).unwrap();
        std::os::unix::fs::symlink(p.join("real"), p.join("alias")).unwrap();
        assert!(is_canonical(&p.join("real").join("windjammer").join("gpu-worker")).unwrap());
        assert!(!is_canonical(&p.join("alias").join("windjammer").join("gpu-worker")).unwrap(), "a link above the tail");
        assert!(!is_canonical(&p.join("alias")).unwrap(), "a link as the tail");
        assert!(!is_canonical(&p.join("real").join("..").join("real")).unwrap(), "a `..` component");
    }

    /// The verbatim prefix and forward slashes name the same plain directory: accepted.
    #[cfg(windows)]
    #[test]
    fn verbatim_and_mixed_separator_forms_of_a_plain_root_are_canonical() {
        let (p, _d) = dir("forms");
        let mixed = PathBuf::from(p.to_string_lossy().replace('\\', "/"));
        assert!(is_canonical(&mixed).unwrap(), "{}", mixed.display());
        assert!(is_canonical(&std::fs::canonicalize(&p).unwrap()).unwrap());
    }

    #[test]
    fn a_canonical_path_is_recognized() {
        let (p, _d) = dir("canon");
        assert!(is_canonical(&p).unwrap());
    }
}
