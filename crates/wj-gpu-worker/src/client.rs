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
    /// The status file is missing or speaks another protocol version.
    BadStatus,
    /// The spool exists but this client cannot set up its own bell.
    NoRing,
}

impl Absent {
    pub fn text(self) -> &'static str {
        match self {
            Absent::NoSpool => "no spool",
            Absent::NoWorker => "no worker listening",
            Absent::BadStatus => "the worker's status is missing or of another version",
            Absent::NoRing => "the client bell could not be made",
        }
    }
}

/// Why a submitted job has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The worker stopped listening.
    NoWorker,
    /// No result before the deadline (and its grace).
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
    /// The device's memory budget in bytes; `None` when it reports none.
    pub budget: Option<u64>,
    /// The largest buffer the device can keep, and the most bytes and buffers one client may keep.
    pub max_buffer: u64,
    pub resident_bytes: u64,
    pub resident_bufs: u64,
}

fn parse_status(text: &str) -> Option<Status> {
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')));
    if get("version")? != proto::VERSION.to_string() {
        return None;
    }
    let number = |k: &str| get(k).and_then(|v| v.parse::<u64>().ok());
    Some(Status {
        device: get("device")?.to_string(),
        admitted: Admitted { f32: get("f32")? == "pass", f64: get("f64")? == "pass" },
        budget: number("budget"),
        max_buffer: number("max_buffer")?,
        resident_bytes: number("resident_bytes")?,
        resident_bufs: number("resident_bufs")?,
    })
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
pub const CLIENT_GRACE_MS: u32 = 2000;

/// How long a client waits for the result of a job whose deadline is `deadline_ms`, before it gives the job up.
pub fn wait_for(deadline_ms: u32) -> Duration {
    Duration::from_millis(deadline_ms as u64 + CLIENT_GRACE_MS as u64)
}

/// A process-unique client id: `[a-z0-9]{1,32}`.
fn client_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let k = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("p{}n{:x}k{}", std::process::id(), nanos, k)
}

/// Connect to the worker serving `root`.
pub fn connect(root: &Path) -> Result<Client, Absent> {
    let dir = spool::open_dir(root).map_err(|_| Absent::NoSpool)?;
    if !spool::alive(&dir, BELL) {
        return Err(Absent::NoWorker);
    }
    let text = std::fs::read_to_string(root.join(STATUS)).map_err(|_| Absent::BadStatus)?;
    let status = parse_status(&text).ok_or(Absent::BadStatus)?;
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
        let until = Instant::now() + wait_for(job.deadline_ms);
        let expect = job.expect();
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
/// database (never from the environment). `None`: no home directory.
pub fn default_root() -> Option<PathBuf> {
    let home = crate::home::home_dir()?;
    Some(if cfg!(target_os = "macos") { home.join("Library/Caches/windjammer/gpu-worker") } else { home.join(".cache/windjammer/gpu-worker") })
}
