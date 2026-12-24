//! The spool's file primitives (design §2.2, §3.2, §3.3 T3/T4/T8). The worker opens its directories once, by
//! descriptor, and reaches every file relative to them (`openat`, `renameat`, `unlinkat`), never by path, so a
//! directory swapped for a symlink afterwards redirects nothing. A spool directory must be this user's and writable by
//! nobody else. A job file must be a regular file with one link, owned by this user and within the size cap; a bell
//! must be a FIFO, and counts as a client's only when this user owns it. Unix only.

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// An open file or directory descriptor, closed on drop.
#[derive(Debug)]
pub struct Fd(pub libc::c_int);

impl Drop for Fd {
    fn drop(&mut self) {
        // SAFETY: the descriptor is ours and closed once.
        unsafe { libc::close(self.0) };
    }
}

fn cstr(s: &str) -> io::Result<CString> {
    CString::new(s).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn cpath(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn check(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

/// `fstat` of an open descriptor.
pub fn stat(fd: &Fd) -> io::Result<libc::stat> {
    // SAFETY: an all-zero `stat` is a valid out-parameter; `fd` is open.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstat(fd.0, &mut st) })?;
    Ok(st)
}

fn is(st: &libc::stat, kind: libc::mode_t) -> bool {
    (st.st_mode & libc::S_IFMT) == kind
}

fn uid() -> libc::uid_t {
    // SAFETY: `getuid` cannot fail.
    unsafe { libc::getuid() }
}

fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// Open a directory by path (startup only): not a symlink, a directory, owned by this user, writable by nobody else.
pub fn open_dir(p: &Path) -> io::Result<Fd> {
    let c = cpath(p)?;
    // SAFETY: `c` is a valid C string.
    let fd = Fd(check(unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) })?);
    own_dir(fd)
}

/// Open (creating 0700 if missing) the subdirectory `name` of `dir`.
pub fn open_subdir(dir: &Fd, name: &str) -> io::Result<Fd> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let made = unsafe { libc::mkdirat(dir.0, c.as_ptr(), 0o700) };
    if made < 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    let fd = Fd(check(unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) })?);
    own_dir(fd)
}

fn own_dir(fd: Fd) -> io::Result<Fd> {
    let st = stat(&fd)?;
    if !is(&st, libc::S_IFDIR) {
        return Err(bad("not a directory"));
    }
    if st.st_uid != uid() {
        return Err(bad("a spool directory owned by another user"));
    }
    // whoever can write here can plant jobs, and replace results and bells
    if st.st_mode & 0o022 != 0 {
        return Err(bad("a spool directory writable by its group or by others (remove that with `chmod go-w`)"));
    }
    Ok(fd)
}

/// A spool file name: `<client>-<seq>` (`[a-z0-9]{1,32}`, `-`, `[0-9]{1,20}`) and the suffix (T3).
pub fn valid_name(name: &str, suffix: &str) -> bool {
    let Some(stem) = name.strip_suffix(suffix) else { return false };
    let Some((client, seq)) = stem.split_once('-') else { return false };
    valid_client(client) && (1..=20).contains(&seq.len()) && seq.bytes().all(|b| b.is_ascii_digit())
}

/// A client id: `[a-z0-9]{1,32}`.
pub fn valid_client(c: &str) -> bool {
    (1..=32).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The names in a directory (sorted; `.`-prefixed names left out).
pub fn list(dir: &Fd) -> io::Result<Vec<String>> {
    // SAFETY: `dup` of an open descriptor; `fdopendir` takes ownership of the copy, `closedir` releases it.
    let copy = check(unsafe { libc::dup(dir.0) })?;
    let d = unsafe { libc::fdopendir(copy) };
    if d.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(copy) };
        return Err(e);
    }
    unsafe { libc::rewinddir(d) };
    let mut names = Vec::new();
    loop {
        // SAFETY: `d` is an open directory stream.
        let e = unsafe { libc::readdir(d) };
        if e.is_null() {
            break;
        }
        // SAFETY: `d_name` is NUL-terminated.
        let name = unsafe { CStr::from_ptr((*e).d_name.as_ptr()) };
        if let Ok(s) = name.to_str() {
            if !s.starts_with('.') {
                names.push(s.to_string());
            }
        }
    }
    unsafe { libc::closedir(d) };
    names.sort();
    Ok(names)
}

/// Why a job file was not read.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a regular file with one link, owned by this user (T3): removed unread.
    NotAJobFile,
    /// Over the size cap (T5).
    TooBig,
}

/// Read a job file into private memory and remove it (T3, T12). `Ok(Err(..))`: refused (and removed). A file that
/// cannot be opened or read (mode 000, a socket, a directory) is refused too: nothing is ever read through it. `Err`:
/// the file was absent (`NotFound`), for a caller that polls for one.
pub fn take_file(dir: &Fd, name: &str, max: u64) -> io::Result<Result<Vec<u8>, Refused>> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let r = unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    let opened = check(r).map(Fd);
    // whatever it was, it leaves the queue (an empty directory too: `AT_REMOVEDIR` never follows a link). An absent
    // name is left alone: a poller would otherwise delete a result renamed into place since its open failed.
    if !matches!(&opened, Err(e) if e.kind() == io::ErrorKind::NotFound) {
        unsafe {
            if libc::unlinkat(dir.0, c.as_ptr(), 0) < 0 {
                libc::unlinkat(dir.0, c.as_ptr(), libc::AT_REMOVEDIR);
            }
        }
    }
    let fd = match opened {
        Ok(fd) => fd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
        Err(_) => return Ok(Err(Refused::NotAJobFile)),
    };
    let Ok(st) = stat(&fd) else { return Ok(Err(Refused::NotAJobFile)) };
    // one link before the unlink above: `st_nlink` is now 0 for a file that had only its spool name
    if !is(&st, libc::S_IFREG) || st.st_nlink != 0 || st.st_uid != uid() {
        return Ok(Err(Refused::NotAJobFile));
    }
    if st.st_size as u64 > max {
        return Ok(Err(Refused::TooBig));
    }
    let mut out = vec![0u8; st.st_size as usize];
    let mut got = 0;
    while got < out.len() {
        // SAFETY: the range is inside `out`.
        let n = unsafe { libc::read(fd.0, out[got..].as_mut_ptr().cast(), out.len() - got) };
        if n <= 0 {
            return Ok(Err(Refused::NotAJobFile)); // unreadable, or shrank while read
        }
        got += n as usize;
    }
    let mut extra = [0u8; 1];
    // SAFETY: one byte into `extra`.
    if unsafe { libc::read(fd.0, extra.as_mut_ptr().cast(), 1) } != 0 {
        return Ok(Err(Refused::NotAJobFile)); // grew while read
    }
    Ok(Ok(out))
}

/// Read the small regular file `dir/name` (at most `max` bytes): `openat` with `O_NOFOLLOW`, a regular file owned by
/// this user. Nothing is removed.
pub fn read_small(dir: &Fd, name: &str, max: u64) -> io::Result<Vec<u8>> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let fd = Fd(check(unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC) })?);
    let st = stat(&fd)?;
    if !is(&st, libc::S_IFREG) || st.st_uid != uid() || st.st_size as u64 > max {
        return Err(bad("not a small regular file of this user"));
    }
    let mut out = vec![0u8; st.st_size as usize];
    let mut got = 0;
    while got < out.len() {
        // SAFETY: the range is inside `out`.
        let n = unsafe { libc::read(fd.0, out[got..].as_mut_ptr().cast(), out.len() - got) };
        if n <= 0 {
            return Err(bad("unreadable or shrank while read"));
        }
        got += n as usize;
    }
    Ok(out)
}

/// Write `bytes` as `dir/name`, atomically: a new temporary file (`O_EXCL`, never followed), then a rename (T3, T8).
pub fn write_file(dir: &Fd, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = cstr(&format!(".{name}.tmp"))?;
    let dst = cstr(name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `dir` is open, the names valid C strings.
    let mut r = unsafe { libc::openat(dir.0, tmp.as_ptr(), flags, 0o600 as libc::c_uint) };
    if r < 0 && io::Error::last_os_error().kind() == io::ErrorKind::AlreadyExists {
        unsafe { libc::unlinkat(dir.0, tmp.as_ptr(), 0) };
        r = unsafe { libc::openat(dir.0, tmp.as_ptr(), flags, 0o600 as libc::c_uint) };
    }
    let fd = Fd(check(r)?);
    let mut put = 0;
    while put < bytes.len() {
        // SAFETY: the range is inside `bytes`.
        let n = unsafe { libc::write(fd.0, bytes[put..].as_ptr().cast(), bytes.len() - put) };
        if n < 0 {
            let e = io::Error::last_os_error();
            unsafe { libc::unlinkat(dir.0, tmp.as_ptr(), 0) };
            return Err(e);
        }
        put += n as usize;
    }
    drop(fd);
    // SAFETY: as above.
    if let Err(e) = check(unsafe { libc::renameat(dir.0, tmp.as_ptr(), dir.0, dst.as_ptr()) }) {
        // e.g. the destination is a directory: nothing is replaced, the temporary goes
        unsafe { libc::unlinkat(dir.0, tmp.as_ptr(), 0) };
        return Err(e);
    }
    Ok(())
}

/// Remove `dir/name` (missing is fine).
pub fn remove(dir: &Fd, name: &str) {
    if let Ok(c) = cstr(name) {
        // SAFETY: `dir` is open, `c` a valid C string.
        unsafe { libc::unlinkat(dir.0, c.as_ptr(), 0) };
    }
}

/// Ring the FIFO `dir/name` once, without blocking: `Ok(false)` when nobody listens (`ENXIO`) or it is missing.
/// Anything that is not a FIFO is left alone (T8).
pub fn ring(dir: &Fd, name: &str) -> io::Result<bool> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let r = unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    let fd = match check(r) {
        Ok(fd) => Fd(fd),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENXIO) | Some(libc::ENOENT)) => return Ok(false),
        Err(e) => return Err(e),
    };
    if !is(&stat(&fd)?, libc::S_IFIFO) {
        return Err(bad("a bell that is not a FIFO"));
    }
    // a full pipe already holds a pending wake
    // SAFETY: one byte.
    unsafe { libc::write(fd.0, b"!".as_ptr().cast(), 1) };
    Ok(true)
}

/// What a look at a bell says about who listens there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bell {
    /// This user's FIFO, with a reader.
    Listening,
    /// Nobody: no reader (`ENXIO`), nothing by that name (`ENOENT`), or something that is not this user's FIFO.
    Gone,
    /// The look itself failed (say `EMFILE` or `EINTR`): it says nothing about the listener.
    Unknown,
}

/// Is anybody listening on the FIFO `dir/name`? Writes nothing.
pub fn alive(dir: &Fd, name: &str) -> Bell {
    alive_as(dir, name, uid(), open_bell)
}

/// The open `alive` makes: for writing, not blocking, so a FIFO without a reader fails with `ENXIO`.
fn open_bell(dir: &Fd, name: &CStr) -> io::Result<Fd> {
    // SAFETY: `dir` is open, `name` a valid C string.
    let r = unsafe { libc::openat(dir.0, name.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    check(r).map(Fd)
}

/// `alive` for the bells of `owner`, opening with `open` (both are arguments so a test can stand in another user or a
/// failing open).
///
/// A FIFO of another user is `Gone`, not merely refused: every client is this user, so such a file is not the bell the
/// client made, and the client cannot be woken through it. Keeping its buffers would hold device memory for as long as
/// somebody else kept that FIFO open. The owner is looked at before the open, which the other user's mode could refuse.
fn alive_as(dir: &Fd, name: &str, owner: libc::uid_t, open: impl FnOnce(&Fd, &CStr) -> io::Result<Fd>) -> Bell {
    let Ok(c) = cstr(name) else { return Bell::Gone };
    let ours = |st: &libc::stat| is(st, libc::S_IFIFO) && st.st_uid == owner;
    // SAFETY: an all-zero `stat` is a valid out-parameter; `dir` is open, `c` a valid C string.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if let Err(e) = check(unsafe { libc::fstatat(dir.0, c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) }) {
        return if e.raw_os_error() == Some(libc::ENOENT) { Bell::Gone } else { Bell::Unknown };
    }
    if !ours(&st) {
        return Bell::Gone;
    }
    match open(dir, &c) {
        // the name may have changed hands since the look above
        Ok(fd) => match stat(&fd) {
            Ok(st) if ours(&st) => Bell::Listening,
            Ok(_) => Bell::Gone,
            Err(_) => Bell::Unknown,
        },
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENXIO) | Some(libc::ENOENT)) => Bell::Gone,
        Err(_) => Bell::Unknown,
    }
}

/// Make the FIFO `dir/name` if missing (`mkfifoat` on the directory descriptor, never by path); refuse anything else
/// there.
pub fn make_fifo(dir: &Fd, name: &str) -> io::Result<()> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let r = unsafe { libc::mkfifoat(dir.0, c.as_ptr(), 0o600) };
    if r < 0 && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    let fd = Fd(check(unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC) })?);
    let st = stat(&fd)?;
    if !is(&st, libc::S_IFIFO) || st.st_uid != uid() {
        return Err(bad("a bell that is not this user's FIFO"));
    }
    Ok(())
}

/// Open the FIFO `dir/name` for listening: read and write (so it never reports end of file), not blocking.
pub fn listen(dir: &Fd, name: &str) -> io::Result<Fd> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let fd = Fd(check(unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC) })?);
    if !is(&stat(&fd)?, libc::S_IFIFO) {
        return Err(bad("a bell that is not a FIFO"));
    }
    Ok(fd)
}

/// Wait up to `ms` for a ring on `fd`, then drain it. `true`: rung.
pub fn wait(fd: &Fd, ms: i32) -> bool {
    let mut p = libc::pollfd { fd: fd.0, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    let n = unsafe { libc::poll(&mut p, 1, ms) };
    if n <= 0 {
        return false;
    }
    let mut buf = [0u8; 256];
    // SAFETY: into `buf`; the descriptor does not block.
    while unsafe { libc::read(fd.0, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    true
}

/// Take the worker lock (`flock`, not blocking): `Ok(None)` when another worker holds it.
pub fn lock(dir: &Fd, name: &str) -> io::Result<Option<Fd>> {
    let c = cstr(name)?;
    // SAFETY: `dir` is open, `c` a valid C string.
    let fd = Fd(check(unsafe { libc::openat(dir.0, c.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600 as libc::c_uint) })?);
    if !is(&stat(&fd)?, libc::S_IFREG) {
        return Err(bad("a lock that is not a regular file"));
    }
    // SAFETY: `fd` is open.
    if unsafe { libc::flock(fd.0, libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::WouldBlock { Ok(None) } else { Err(e) };
    }
    Ok(Some(fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory `open_dir` accepts whatever the umask.
    fn private_dir(p: &Path) {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p).expect("dir");
    }

    /// A fresh spool directory holding one FIFO, `c.bell`.
    fn bell_dir(tag: &str) -> (std::path::PathBuf, Fd) {
        let base = std::fs::canonicalize(std::env::temp_dir()).expect("temp dir");
        let p = base.join(format!("wjgw-{tag}-{}", std::process::id()));
        private_dir(&p);
        let dir = open_dir(&p).expect("open");
        make_fifo(&dir, "c.bell").expect("fifo");
        (p, dir)
    }

    #[test]
    fn a_bell_is_listening_only_while_it_has_a_reader() {
        let (p, dir) = bell_dir("reader");
        assert_eq!(alive(&dir, "c.bell"), Bell::Gone, "no reader");
        let reader = listen(&dir, "c.bell").expect("listen");
        assert_eq!(alive(&dir, "c.bell"), Bell::Listening);
        drop(reader);
        assert_eq!(alive(&dir, "c.bell"), Bell::Gone, "the reader left");
        assert_eq!(alive(&dir, "missing.bell"), Bell::Gone);
        std::fs::write(p.join("file.bell"), b"").expect("file");
        assert_eq!(alive(&dir, "file.bell"), Bell::Gone, "a regular file");
        std::os::unix::fs::symlink(p.join("c.bell"), p.join("link.bell")).expect("link");
        let _reader = listen(&dir, "c.bell").expect("listen");
        assert_eq!(alive(&dir, "link.bell"), Bell::Gone, "a link to a listening bell");
        std::fs::remove_dir_all(&p).ok();
    }

    /// Making a file another user owns takes root, so the test asks on behalf of another user instead.
    #[test]
    fn a_bell_of_another_user_is_not_the_clients() {
        let (p, dir) = bell_dir("owner");
        let _reader = listen(&dir, "c.bell").expect("listen");
        assert_eq!(alive_as(&dir, "c.bell", uid(), open_bell), Bell::Listening);
        assert_eq!(alive_as(&dir, "c.bell", uid() + 1, open_bell), Bell::Gone);
        // its owner's mode may refuse the open: that must not turn it into an unknown
        let refused = |_: &Fd, _: &CStr| Err(io::Error::from_raw_os_error(libc::EACCES));
        assert_eq!(alive_as(&dir, "c.bell", uid() + 1, refused), Bell::Gone);
        std::fs::remove_dir_all(&p).ok();
    }

    #[test]
    fn a_transient_open_error_does_not_say_the_client_is_gone() {
        let (p, dir) = bell_dir("transient");
        let failing = |errno: libc::c_int| alive_as(&dir, "c.bell", uid(), move |_, _| Err(io::Error::from_raw_os_error(errno)));
        for errno in [libc::EMFILE, libc::ENFILE, libc::EINTR, libc::ENOMEM, libc::EACCES] {
            assert_eq!(failing(errno), Bell::Unknown, "errno {errno}");
        }
        for errno in [libc::ENXIO, libc::ENOENT] {
            assert_eq!(failing(errno), Bell::Gone, "errno {errno}");
        }
        std::fs::remove_dir_all(&p).ok();
    }

    /// The client polls for a result while the worker renames it into place: a poll that finds nothing removes nothing.
    #[test]
    fn polling_for_a_result_never_deletes_it() {
        let base = std::fs::canonicalize(std::env::temp_dir()).expect("temp dir");
        let p = base.join(format!("wjgw-poll-{}", std::process::id()));
        private_dir(&p);
        let dir = open_dir(&p).expect("open");
        let (taken, next) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            let taken = taken; // dropped on a failed assertion, which ends the writer
            let dir = &dir;
            s.spawn(move || {
                for i in 0..2_000 {
                    write_file(dir, &format!("a-{i}.res"), b"x").expect("write");
                    if next.recv().is_err() {
                        break;
                    }
                }
            });
            for i in 0..2_000 {
                let name = format!("a-{i}.res");
                let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    match take_file(dir, &name, 16) {
                        Ok(got) => break assert_eq!(got, Ok(b"x".to_vec())),
                        Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound),
                    }
                    assert!(std::time::Instant::now() < until, "{name} was deleted by a poll that did not read it");
                }
                taken.send(()).expect("writer");
            }
        });
        std::fs::remove_dir_all(&p).ok();
    }

    #[test]
    fn names_follow_the_grammar() {
        assert!(valid_name("abc123-42.job", ".job"));
        for n in ["../x-1.job", "a/b-1.job", "A-1.job", "abc-.job", "-1.job", "abc-1x.job", "abc-1.res", "abc-1.job.tmp", ""] {
            assert!(!valid_name(n, ".job"), "{n} accepted");
        }
        assert!(!valid_name(&format!("{}-1.job", "a".repeat(33)), ".job"));
        assert!(!valid_name(&format!("a-{}.job", "1".repeat(21)), ".job"));
    }
}
