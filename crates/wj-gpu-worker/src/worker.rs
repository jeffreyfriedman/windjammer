//! The `serve` loop (design §2.2): block on the bell, drain `in/` in name order, and for each job copy it into private
//! memory, remove it, decode and validate it, run it on the device, write the result to `out/` and ring the client.
//! One job at a time. Nothing in `out/` is ever read (T8); no path is built from a file's contents (T3).

use crate::caps::Caps;
use crate::kir::{self, Data, Kernel, Width};
use crate::proto::{self, Code, Reply, Request, Upload};
use crate::residency::Residency;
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

/// A compute device. The worker hands it validated kernels only. Its resident buffers are named by slot numbers the
/// worker assigns: a device never sees a client or a client's names.
pub trait Device {
    /// A stable key for the adapter and driver (calibration and bars are per key).
    fn key(&self) -> String;
    /// The widths that passed the contract probe.
    fn admitted(&self) -> Admitted;
    /// Keep `data` (floats at `width`) as the buffer `slot`.
    fn store(&mut self, slot: u64, width: Width, data: Data) -> Result<(), DeviceError>;
    /// Free the buffer `slot` (a slot the device no longer holds is fine).
    fn free(&mut self, slot: u64);
    /// Elements `lo..lo + n` of the buffer `slot` (the worker has checked the range).
    fn load(&mut self, slot: u64, lo: u64, n: u64) -> Result<Data, DeviceError>;
    /// Run a validated kernel before `deadline`. In a `Data::Resident` buffer `name` is the slot to bind; a written one
    /// keeps the lanes the kernel stores.
    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError>;
    /// Destroy the device's state (after a loss or a timeout at the worker's cap): every slot is gone.
    fn reset(&mut self);
    /// A count that changes whenever the device dropped its slots; the worker then forgets every resident name.
    fn epoch(&self) -> u64;
    /// The device's memory budget in bytes. `None`: it reports none, and a client then keeps nothing resident.
    fn budget(&self) -> Option<u64> {
        None
    }
    /// The largest buffer the device can keep, in bytes.
    fn max_buffer_size(&self) -> u64 {
        u64::MAX
    }
}

/// The status file's text (advisory: the client verifies every result regardless, T13). `resident_bytes` and
/// `resident_bufs` are what one client may keep.
pub fn status_text(dev: &dyn Device, caps: &Caps) -> String {
    let a = dev.admitted();
    let pass = |b: bool| if b { "pass" } else { "fail" };
    let budget = dev.budget().map_or(String::new(), |b| format!("budget={b}\n"));
    format!(
        "version={}\nkinds=compute\ndevice={}\nf32={}\nf64={}\npid={}\n{budget}max_buffer={}\nresident_bytes={}\nresident_bufs={}\n",
        proto::VERSION,
        dev.key().replace(['\n', '='], "_"),
        pass(a.f32),
        pass(a.f64),
        std::process::id(),
        dev.max_buffer_size(),
        caps.max_resident_bytes.min(caps.max_resident_total_bytes),
        caps.max_resident_bufs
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
    spool::write_file(&sp.root, STATUS, status_text(dev, caps).as_bytes())?;
    let mut errors = 0u32;
    let mut held = Residency::new(dev.epoch());
    loop {
        if stop.load(Ordering::SeqCst) {
            spool::remove(&sp.root, STATUS);
            return Ok(Stopped::Asked);
        }
        spool::wait(&sp.bell, 1000);
        held.sync(dev.epoch());
        // a client that stopped listening on its bell is gone: its buffers are freed
        held.retain_clients(|client| spool::alive(&sp.ring, &format!("{client}.bell")), dev);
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
                Ok(Ok(bytes)) => Server { dev: &mut *dev, caps, errors: &mut errors, held: &mut held, client: &client }.answer(&bytes),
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

/// What answering one job of `client` needs.
struct Server<'a> {
    dev: &'a mut dyn Device,
    caps: &'a Caps,
    errors: &'a mut u32,
    held: &'a mut Residency,
    client: &'a str,
}

impl Server<'_> {
    /// Decode, check and carry out one job: the reply, and the width its lanes are written at.
    fn answer(mut self, bytes: &[u8]) -> (Reply, Width) {
        let job = match proto::decode_job(bytes, self.caps) {
            Ok(j) => j,
            Err(proto::Bad(c)) => return (Reply::Err(c), Width::F32),
        };
        self.held.sync(self.dev.epoch());
        let mut width = Width::F32;
        let reply = match job.request {
            Request::Run { uploads, kernel } => {
                width = kernel.width;
                self.run(job.deadline_ms, uploads, kernel)
            }
            Request::Upload { width, upload } => self.upload(job.deadline_ms, width, upload),
            Request::Release { names } => self.release(&names),
            Request::Read { name, lo, n } => self.read(job.deadline_ms, name, lo, n),
            Request::ResetNamespace => {
                self.held.reset_client(self.client, self.dev);
                Ok(Reply::Done)
            }
        };
        (reply.unwrap_or_else(Reply::Err), width)
    }

    fn run(&mut self, deadline_ms: u32, uploads: Vec<Upload>, mut k: Kernel) -> Result<Reply, Code> {
        if let Err(e) = kir::validate(&k, self.caps) {
            return Err(if matches!(e, kir::Invalid::Cap(_)) { Code::Cap } else { Code::InvalidIr });
        }
        if !self.dev.admitted().admits(k.width) {
            return Err(Code::WidthNotAdmitted);
        }
        // every check comes before anything is kept
        self.held.fits(self.client, k.width, &uploads, self.caps, self.dev.max_buffer_size())?;
        for (i, b) in k.bufs.iter().enumerate() {
            let Data::Resident { name, kind, len } = b.data else { continue };
            let found = match uploads.iter().find(|u| u.name == name) {
                Some(u) => (k.width, u.data.kind(), u.data.len() as u64),
                None => self.held.find(self.client, name).map(|h| (h.width, h.kind, h.len)).ok_or(Code::UnknownBuffer)?,
            };
            // a float buffer has the width it was uploaded at; an integer buffer is the same at either
            if (found.1, found.2) != (kind, len) || (kind == kir::BufKind::Float && found.0 != k.width) {
                return Err(Code::InvalidIr);
            }
            // a written buffer is bound once: the validator's role checks assume buffers do not alias
            if b.written && k.bufs.iter().enumerate().any(|(j, o)| j != i && matches!(o.data, Data::Resident { name: n, .. } if n == name)) {
                return Err(Code::InvalidIr);
            }
        }
        // what a failed run leaves unknown: its uploads and the resident buffers it writes
        let mut doomed: Vec<u64> = uploads.iter().map(|u| u.name).collect();
        doomed.extend(k.bufs.iter().filter(|b| b.written).filter_map(|b| match b.data {
            Data::Resident { name, .. } => Some(name),
            _ => None,
        }));
        for u in uploads {
            if let Err(e) = self.held.store(self.client, k.width, u, self.dev) {
                self.drop_names(&doomed);
                return Err(self.device_error(e, deadline_ms));
            }
        }
        for b in &mut k.bufs {
            if let Data::Resident { name, .. } = &mut b.data {
                *name = self.held.find(self.client, *name).ok_or(Code::UnknownBuffer)?.slot;
            }
        }
        let ms = (deadline_ms as u64).min(self.caps.max_job_ms);
        match self.dev.run(&k, Instant::now() + Duration::from_millis(ms)) {
            Ok(o) => {
                *self.errors = 0;
                let flagged = o.flags.len() as u32;
                Ok(Reply::Ok { outs: o.outs, flagged, flags: o.flags })
            }
            Err(e) => {
                self.drop_names(&doomed);
                Err(self.device_error(e, deadline_ms))
            }
        }
    }

    fn upload(&mut self, deadline_ms: u32, width: Width, upload: Upload) -> Result<Reply, Code> {
        if upload.data.kind() == kir::BufKind::Float && !self.dev.admitted().admits(width) {
            return Err(Code::WidthNotAdmitted);
        }
        self.held.fits(self.client, width, std::slice::from_ref(&upload), self.caps, self.dev.max_buffer_size())?;
        match self.held.store(self.client, width, upload, self.dev) {
            Ok(()) => Ok(Reply::Done),
            Err(e) => Err(self.device_error(e, deadline_ms)),
        }
    }

    fn release(&mut self, names: &[u64]) -> Result<Reply, Code> {
        if self.drop_names(names) {
            Ok(Reply::Done)
        } else {
            Err(Code::UnknownBuffer)
        }
    }

    fn read(&mut self, deadline_ms: u32, name: u64, lo: u64, n: u64) -> Result<Reply, Code> {
        let h = self.held.find(self.client, name).ok_or(Code::UnknownBuffer)?;
        if n == 0 || lo.checked_add(n).is_none_or(|end| end > h.len) {
            return Err(Code::Malformed);
        }
        match self.dev.load(h.slot, lo, n) {
            Ok(data) => Ok(Reply::Data { width: h.width, data }),
            Err(e) => Err(self.device_error(e, deadline_ms)),
        }
    }

    /// Release the client's own `names`; `false` when it did not hold one of them.
    fn drop_names(&mut self, names: &[u64]) -> bool {
        names.iter().fold(true, |all, n| self.held.release(self.client, *n, self.dev) && all)
    }

    /// A failed device call as its reply code. Nothing is retried. A loss, or a timeout at the worker's own cap,
    /// destroys the device's state (every client's buffers) and counts towards stopping the worker: a timeout the
    /// client's deadline caused (shorter than the cap), or a job too big for the device's memory, is the job's.
    fn device_error(&mut self, e: DeviceError, deadline_ms: u32) -> Code {
        let device_fault = match e {
            DeviceError::Lost => true,
            DeviceError::Timeout => deadline_ms as u64 >= self.caps.max_job_ms,
            DeviceError::OutOfMemory => false,
        };
        if device_fault {
            *self.errors += 1;
            self.dev.reset();
            self.held.sync(self.dev.epoch());
        }
        match e {
            DeviceError::Lost => Code::DeviceLost,
            DeviceError::Timeout => Code::Timeout,
            DeviceError::OutOfMemory => Code::OutOfMemory,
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
