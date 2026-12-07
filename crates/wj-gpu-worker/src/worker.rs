//! The `serve` loop (design §2.2): block on the bell, drain `in/` in name order, and for each job copy it into private
//! memory, remove it, decode and validate it, run it on the device, write the result to `out/` and ring the client.
//! One job at a time. Nothing in `out/` is ever read (T8); no path is built from a file's contents (T3).

use crate::caps::Caps;
use crate::kir::{self, Kernel, Width};
use crate::proto::{self, Code, Kind, Reply};
use crate::spool::{self, Fd};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The spool's fixed names.
pub const BELL: &str = "bell";
pub const LOCK: &str = "worker.lock";
pub const STATUS: &str = "status";
pub const IN: &str = "in";
pub const OUT: &str = "out";
pub const RING: &str = "ring";

/// What a device reports after its contract probes (design §4): the widths it computes bit-exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub f32: bool,
    pub f64: bool,
}

impl Admitted {
    pub fn admits(self, w: Width) -> bool {
        match w {
            Width::F32 => self.f32,
            Width::F64 => self.f64,
        }
    }
}

/// A device failure: a job error, never retried (T6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceError {
    Lost,
    Timeout,
    OutOfMemory,
}

/// A device's answer for a launch: the written buffers' lanes `lo..lo+n` and the flagged lanes (offsets from `lo`).
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub outs: Vec<Vec<f64>>,
    pub flags: Vec<u32>,
}

/// A compute device. The worker hands it validated kernels only.
pub trait Device {
    /// A stable key for the adapter and driver (calibration and bars are per key).
    fn key(&self) -> String;
    /// The widths that passed the contract probe.
    fn admitted(&self) -> Admitted;
    /// Run a validated kernel before `deadline`.
    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError>;
}

/// The status file's text (advisory: the client verifies every result regardless, T13).
pub fn status_text(dev: &dyn Device) -> String {
    let a = dev.admitted();
    let pass = |b: bool| if b { "pass" } else { "fail" };
    format!(
        "version={}\nkinds=compute\ndevice={}\nf32={}\nf64={}\npid={}\n",
        proto::VERSION,
        dev.key().replace(['\n', '='], "_"),
        pass(a.f32),
        pass(a.f64),
        std::process::id()
    )
}

/// The open spool of a serving worker.
struct Spool {
    root: Fd,
    inq: Fd,
    out: Fd,
    ring: Fd,
    bell: Fd,
    _lock: Fd,
}

/// Why `serve_with` returned.
#[derive(Debug)]
pub enum Stopped {
    /// Asked to stop.
    Asked,
    /// Another worker serves this spool.
    AlreadyServing,
    /// Too many consecutive device errors (T6).
    DeviceFailed,
}

/// Open the spool at `root` (absolute and canonical: no component a symlink, §3.2), creating what is missing.
fn open(root: &Path) -> io::Result<Option<Spool>> {
    if !root.is_absolute() || std::fs::canonicalize(root)? != root {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the spool path must be absolute and canonical"));
    }
    let dir = spool::open_dir(root)?;
    let Some(lock) = spool::lock(&dir, LOCK)? else { return Ok(None) };
    let (inq, out, ring) = (spool::open_subdir(&dir, IN)?, spool::open_subdir(&dir, OUT)?, spool::open_subdir(&dir, RING)?);
    spool::make_fifo(&dir, BELL)?;
    let bell = spool::listen(&dir, BELL)?;
    Ok(Some(Spool { root: dir, inq, out, ring, bell, _lock: lock }))
}

/// Serve the spool at `root` with `dev` until `stop` is set (and the bell rung) or the device fails for good.
pub fn serve_with(root: &Path, dev: &mut dyn Device, caps: &Caps, stop: &AtomicBool) -> io::Result<Stopped> {
    std::fs::create_dir_all(root)?;
    let Some(sp) = open(root)? else { return Ok(Stopped::AlreadyServing) };
    spool::write_file(&sp.root, STATUS, status_text(dev).as_bytes())?;
    let mut errors = 0u32;
    loop {
        if stop.load(Ordering::SeqCst) {
            spool::remove(&sp.root, STATUS);
            return Ok(Stopped::Asked);
        }
        spool::wait(&sp.bell, 1000);
        let names: Vec<String> = spool::list(&sp.inq)?.into_iter().filter(|n| spool::valid_name(n, ".job")).collect();
        let mut per_client: std::collections::HashMap<String, usize> = Default::default();
        for (taken, name) in names.iter().enumerate() {
            let client = name.split_once('-').map(|(c, _)| c.to_string()).unwrap_or_default();
            let count = per_client.entry(client.clone()).or_default();
            *count += 1;
            let over = taken >= caps.max_queue || *count > caps.max_inflight_per_client;
            // one bad entry never stops the worker: whatever cannot be taken is skipped (and was removed unread)
            let (reply, width) = match spool::take_file(&sp.inq, name, caps.max_job_bytes) {
                Err(_) | Ok(Err(spool::Refused::NotAJobFile)) => continue, // removed unread, no answer
                Ok(Err(spool::Refused::TooBig)) => (Reply::Err(Code::Cap), Width::F32),
                Ok(Ok(_)) if over => (Reply::Err(Code::Busy), Width::F32),
                Ok(Ok(bytes)) => run_job(&bytes, dev, caps, &mut errors),
            };
            let res = name.replace(".job", ".res");
            // a result that cannot be written (its name is a directory, say) is dropped: the client times out
            if spool::write_file(&sp.out, &res, &proto::encode_reply(&reply, width)).is_ok() {
                let _ = spool::ring(&sp.ring, &format!("{client}.bell"));
            }
            if errors >= caps.max_device_errors {
                spool::remove(&sp.root, STATUS);
                return Ok(Stopped::DeviceFailed);
            }
        }
    }
}

/// Decode, validate and run one job.
fn run_job(bytes: &[u8], dev: &mut dyn Device, caps: &Caps, errors: &mut u32) -> (Reply, Width) {
    match proto::job_kind(bytes) {
        Err(proto::Bad(c)) => return (Reply::Err(c), Width::F32),
        Ok(Kind::Panel) => return (Reply::Err(Code::Unsupported), Width::F32),
        Ok(Kind::Compute) => {}
    }
    let job = match proto::decode_job(bytes, caps) {
        Ok(j) => j,
        Err(proto::Bad(c)) => return (Reply::Err(c), Width::F32),
    };
    let k = &job.kernel;
    if let Err(e) = kir::validate(k, caps) {
        let code = if matches!(e, kir::Invalid::Cap(_)) { Code::Cap } else { Code::InvalidIr };
        return (Reply::Err(code), k.width);
    }
    if !dev.admitted().admits(k.width) {
        return (Reply::Err(Code::WidthNotAdmitted), k.width);
    }
    let ms = (job.deadline_ms as u64).min(caps.max_job_ms);
    match dev.run(k, Instant::now() + Duration::from_millis(ms)) {
        Ok(o) => {
            *errors = 0;
            let flagged = o.flags.len() as u32;
            (Reply::Ok { outs: o.outs, flagged, flags: o.flags }, k.width)
        }
        Err(e) => {
            // only the device's own faults count towards stopping the worker: a timeout the client's deadline
            // caused (shorter than the worker's cap), or a job too big for the device's memory, is the job's
            let device_fault = match e {
                DeviceError::Lost => true,
                DeviceError::Timeout => job.deadline_ms as u64 >= caps.max_job_ms,
                DeviceError::OutOfMemory => false,
            };
            if device_fault {
                *errors += 1;
            }
            let c = match e {
                DeviceError::Lost => Code::DeviceLost,
                DeviceError::Timeout => Code::Timeout,
                DeviceError::OutOfMemory => Code::OutOfMemory,
            };
            (Reply::Err(c), k.width)
        }
    }
}

/// A worker serving on a thread of this process (tests and the client's own fake route).
pub struct Handle {
    root: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<io::Result<Stopped>>>,
}

impl Handle {
    /// Serve `root` with `dev` on a new thread; returns once the bell exists (the worker is listening).
    pub fn spawn(root: &Path, mut dev: Box<dyn Device + Send>, caps: Caps) -> io::Result<Handle> {
        let stop = Arc::new(AtomicBool::new(false));
        let (r, s) = (root.to_path_buf(), stop.clone());
        let thread = std::thread::spawn(move || serve_with(&r, dev.as_mut(), &caps, &s));
        let until = Instant::now() + Duration::from_secs(10);
        while !root.join(STATUS).exists() {
            if thread.is_finished() || Instant::now() > until {
                let r = thread.join().map_err(|_| io::Error::other("the worker thread panicked"))?;
                return Err(io::Error::other(format!("the worker did not start: {r:?}")));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(Handle { root: root.to_path_buf(), stop, thread: Some(thread) })
    }

    /// Stop and wait for the thread.
    pub fn stop(mut self) -> io::Result<Stopped> {
        self.halt()
    }

    fn halt(&mut self) -> io::Result<Stopped> {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(d) = spool::open_dir(&self.root) {
            let _ = spool::ring(&d, BELL);
        }
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| io::Error::other("the worker thread panicked"))?,
            None => Ok(Stopped::Asked),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.halt();
    }
}
