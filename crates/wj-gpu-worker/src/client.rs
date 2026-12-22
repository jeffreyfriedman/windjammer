//! The client side (design §2.2): write a job, ring the worker's bell, block on the client's own bell until the
//! result arrives or the deadline passes, then take the result. `connect` says in one syscall whether a worker is
//! listening (`ENXIO` on its bell: none), so a run without a worker falls back to the CPU at once.

use crate::kir::Width;
use crate::proto::{self, Job, Reply};
use crate::spool::{self, Fd};
use crate::worker::{Admitted, BELL, IN, OUT, RING, STATUS};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Why there is no worker route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absent {
    /// No spool directory.
    NoSpool,
    /// Nobody listens on the bell.
    NoWorker,
    /// The status file is present but unreadable or speaks another protocol version. (A missing status file is
    /// `NoWorker`: the worker writes it after it starts listening and removes it when it stops, so with no status
    /// there is no serving worker, whoever still holds the bell open.)
    BadStatus,
    /// The spool exists but this client cannot set up its own bell.
    NoRing,
}

impl Absent {
    pub fn text(self) -> &'static str {
        match self {
            Absent::NoSpool => "no spool",
            Absent::NoWorker => "no worker listening",
            Absent::BadStatus => "the worker's status is unreadable or of another version",
            Absent::NoRing => "the client bell could not be made",
        }
    }
}

/// Why a submitted job has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The worker stopped listening.
    NoWorker,
    /// No result before the deadline (and its margin).
    Timeout,
    /// The result did not decode as an answer to this job.
    Malformed,
    /// A spool file operation failed.
    Io,
}

/// The worker's advertised status (advisory, T13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub device: String,
    pub admitted: Admitted,
}

fn parse_status(text: &str) -> Option<Status> {
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')));
    if get("version")? != proto::VERSION.to_string() {
        return None;
    }
    Some(Status { device: get("device")?.to_string(), admitted: Admitted { f32: get("f32")? == "pass", f64: get("f64")? == "pass" } })
}

/// A connection to the worker of one spool.
pub struct Client {
    root: Fd,
    inq: Fd,
    out: Fd,
    ring: Fd,
    id: String,
    seq: u64,
    bell: Fd,
    stale: Vec<String>,
    pub status: Status,
}

/// The time a result may arrive after the job's deadline (transport and queueing).
const MARGIN: Duration = Duration::from_millis(1000);

/// A process-unique client id: `[a-z0-9]{1,32}`.
fn client_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let k = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("p{}n{:x}k{}", std::process::id(), nanos, k)
}

/// Why the status file could not be read: not there means no worker is serving (it is written once the worker listens and
/// removed as it stops, so a bell some other process still holds open, such as a child forked while the worker ran,
/// must not turn a stopped worker into a bad one); anything else is a bad status.
fn status_absent(e: std::io::Error) -> Absent {
    if e.kind() == std::io::ErrorKind::NotFound { Absent::NoWorker } else { Absent::BadStatus }
}

/// The serving worker's status, read without connecting (no ring FIFO is made, nothing is written): for a report
/// line such as `wj doctor`'s.
pub fn peek_status(root: &Path) -> Result<Status, Absent> {
    let dir = spool::open_dir(root).map_err(|_| Absent::NoSpool)?;
    if !spool::alive(&dir, BELL) {
        return Err(Absent::NoWorker);
    }
    let b = spool::read_small(&dir, STATUS, 4096).map_err(status_absent)?;
    parse_status(&String::from_utf8_lossy(&b)).ok_or(Absent::BadStatus)
}

/// Connect to the worker serving `root`.
pub fn connect(root: &Path) -> Result<Client, Absent> {
    let dir = spool::open_dir(root).map_err(|_| Absent::NoSpool)?;
    if !spool::alive(&dir, BELL) {
        return Err(Absent::NoWorker);
    }
    // through the opened spool, like `probe`: never a path re-resolved by name (a link swapped in at the root is not followed)
    let b = spool::read_small(&dir, STATUS, 4096).map_err(status_absent)?;
    let status = parse_status(&String::from_utf8_lossy(&b)).ok_or(Absent::BadStatus)?;
    let sub = |n: &str| spool::open_subdir(&dir, n).map_err(|_| Absent::NoSpool);
    let (inq, out, ring) = (sub(IN)?, sub(OUT)?, sub(RING)?);
    let id = client_id();
    let name = format!("{id}.bell");
    spool::make_fifo(&ring, &name).map_err(|_| Absent::NoRing)?;
    let bell = spool::listen(&ring, &name).map_err(|_| Absent::NoRing)?;
    Ok(Client { root: dir, inq, out, ring, id, seq: 0, bell, stale: Vec::new(), status })
}

impl Client {
    /// Submit `job` and wait for its result.
    pub fn submit(&mut self, job: &Job) -> Result<Reply, Failure> {
        for s in std::mem::take(&mut self.stale) {
            spool::remove(&self.out, &s);
        }
        self.seq += 1;
        let base = format!("{}-{}", self.id, self.seq);
        let (jname, rname) = (format!("{base}.job"), format!("{base}.res"));
        spool::write_file(&self.inq, &jname, &proto::encode_job(job)).map_err(|_| Failure::Io)?;
        match spool::ring(&self.root, BELL) {
            Ok(true) => {}
            _ => {
                spool::remove(&self.inq, &jname);
                return Err(Failure::NoWorker);
            }
        }
        let until = Instant::now() + Duration::from_millis(job.deadline_ms as u64) + MARGIN;
        let expect = (job.kernel.width, job.kernel.n);
        loop {
            match spool::take_file(&self.out, &rname, 1 << 32) {
                Ok(Ok(bytes)) => return proto::decode_reply(&bytes, expect).map_err(|_| Failure::Malformed),
                Ok(Err(_)) => return Err(Failure::Malformed),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(Failure::Io),
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                spool::remove(&self.inq, &jname);
                self.stale.push(rname);
                return Err(Failure::Timeout);
            }
            spool::wait(&self.bell, left.as_millis().min(250) as i32 + 1);
        }
    }

    /// The device key the worker advertised.
    pub fn device(&self) -> &str {
        &self.status.device
    }

    /// The widths the worker admits.
    pub fn admits(&self, w: Width) -> bool {
        self.status.admitted.admits(w)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        for s in &self.stale {
            spool::remove(&self.out, s);
        }
        spool::remove(&self.ring, &format!("{}.bell", self.id));
    }
}

/// The spool every worker and client of this user shares (§3.2): under the user's cache directory, from the password
/// database on unix and the known-folder API on Windows (never from the environment). `None`: no such directory.
pub fn default_root() -> Option<PathBuf> {
    let (base, rel) = spool_base()?;
    Some(join_each(base, rel))
}

/// The cache directory of this user and the spool's components under it (one whole item per OS).
#[cfg(windows)]
fn spool_base() -> Option<(PathBuf, &'static [&'static str])> {
    Some((crate::home::local_app_data()?, &["windjammer", "gpu-worker"]))
}

/// The cache directory of this user and the spool's components under it (one whole item per OS).
#[cfg(target_os = "macos")]
fn spool_base() -> Option<(PathBuf, &'static [&'static str])> {
    Some((crate::home::home_dir()?, &["Library", "Caches", "windjammer", "gpu-worker"]))
}

/// The cache directory of this user and the spool's components under it (one whole item per OS).
#[cfg(all(unix, not(target_os = "macos")))]
fn spool_base() -> Option<(PathBuf, &'static [&'static str])> {
    Some((crate::home::home_dir()?, &[".cache", "windjammer", "gpu-worker"]))
}

/// `base` with each of `rel` joined as its own component, so no `/` is ever mixed into a Windows path.
fn join_each(mut base: PathBuf, rel: &[&str]) -> PathBuf {
    for c in rel {
        base.push(c);
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_default_root_joins_one_component_at_a_time() {
        let root = join_each(PathBuf::from(r"C:\Users\x\AppData\Local"), &["windjammer", "gpu-worker"]);
        let root = root.to_string_lossy().into_owned();
        assert!(!root.contains('/'), "{root}");
        assert!(root.ends_with(r"windjammer\gpu-worker"), "{root}");
    }

    #[cfg(unix)]
    #[test]
    fn the_default_root_joins_one_component_at_a_time() {
        let root = join_each(PathBuf::from("/home/x/.cache"), &["windjammer", "gpu-worker"]);
        let root = root.to_string_lossy().into_owned();
        assert!(!root.contains('\\'), "{root}");
        assert!(root.ends_with("windjammer/gpu-worker"), "{root}");
    }

    #[test]
    fn the_default_root_ends_in_the_spool_components() {
        if let Some(r) = default_root() {
            assert!(r.ends_with(PathBuf::from("windjammer").join("gpu-worker")), "{}", r.display());
            assert!(r.is_absolute(), "{}", r.display());
        }
    }
}
