//! The worker and its client end to end on a temporary spool, with the fake device (design `interp-gpu-worker.md`
//! §3.3 gates S1-S3, C1, F1, F2, N1 and §5 P2). Each security control has a test that fails when the control is
//! removed; `scripts/verify-gpu-worker-mutations.sh` removes each in turn and checks the test turns red.
#![cfg(unix)]

use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use wj_gpu_worker::caps::Caps;
use wj_gpu_worker::client::{self, Absent, Client, Failure};
use wj_gpu_worker::fake::{FakeDevice, Fault};
use wj_gpu_worker::kir::{self, Buf, Data, FOp, Kernel, Op, Uni, Width};
use wj_gpu_worker::proto::{self, Code, Expect, Job, Reply, Request, Upload};
use wj_gpu_worker::worker::{Admitted, Handle, Stopped};

const BOTH: Admitted = Admitted { f32: true, f64: true };

fn spool(tag: &str) -> PathBuf {
    let base = std::fs::canonicalize(std::env::temp_dir()).expect("temp dir");
    let p = base.join(format!("wjgw-{}-{}-{}", tag, std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
    // private whatever the umask: the worker refuses a spool others can write
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&p).expect("spool");
    p
}

fn start(root: &Path, fault: Fault, admitted: Admitted, caps: Caps) -> Handle {
    Handle::spawn(root, Box::new(FakeDevice::new(admitted, fault)), caps).expect("worker starts")
}

fn saxpy(width: Width, n: usize) -> Job {
    let r = |x: f64| if width == Width::F32 { x as f32 as f64 } else { x };
    Job::run(
        5_000,
        Kernel {
            width,
            lo: 0,
            n: n as u32,
            bufs: vec![
                Buf { data: Data::Float((0..n).map(|i| r(i as f64 * 0.1)).collect()), written: false },
                Buf { data: Data::Float((0..n).map(|i| r(1.0 / (i as f64 + 3.0))).collect()), written: true },
            ],
            unis: vec![Uni::F(r(2.5))],
            ops: vec![Op::UniF(0), Op::Load(0, 0), Op::F(FOp::Mul, 0, Some(1)), Op::Load(1, 0), Op::F(FOp::Add, 2, Some(3)), Op::Store(1, 4)],
        },
    )
}

fn kernel(j: &Job) -> &Kernel {
    let Request::Run { kernel, .. } = &j.request else { panic!("a run") };
    kernel
}

fn kernel_mut(j: &mut Job) -> &mut Kernel {
    let Request::Run { kernel, .. } = &mut j.request else { panic!("a run") };
    kernel
}

/// The reference answer: the kernel IR's own semantics, lanes `lo..lo+n` of each written buffer.
fn reference(j: &Job) -> Vec<Vec<f64>> {
    let k = kernel(j);
    let mut out = kir::outputs(k);
    let mut s = kir::scratch();
    for l in 0..k.n {
        kir::eval_lane(k, l, &mut out, kir::EvalMode::default(), &mut s);
    }
    k.bufs.iter().zip(out).filter(|(b, _)| b.written).map(|(_, v)| v[k.lo as usize..k.lo as usize + k.n as usize].to_vec()).collect()
}

fn ok(r: Reply) -> Vec<Vec<f64>> {
    match r {
        Reply::Ok { outs, flagged: 0, .. } => outs,
        other => panic!("expected a clean result, got {other:?}"),
    }
}

#[test]
fn compute_jobs_round_trip_bit_exact_at_both_widths() {
    let root = spool("rt");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert!(c.admits(Width::F32) && c.admits(Width::F64));
    for w in [Width::F32, Width::F64] {
        let j = saxpy(w, 10_000);
        let got = ok(c.submit(&j).expect("result"));
        let want = reference(&j);
        assert!(got.iter().flatten().zip(want.iter().flatten()).all(|(a, b)| a.to_bits() == b.to_bits()), "{w:?} differs");
    }
}

#[test]
fn no_worker_is_reported_at_connect_without_waiting() {
    let root = spool("none");
    assert_eq!(client::connect(&root.join("missing")).err(), Some(Absent::NoSpool));
    let t = std::time::Instant::now();
    assert_eq!(client::connect(&root).err(), Some(Absent::NoWorker));
    let w = start(&root, Fault::None, BOTH, Caps::default());
    drop(w); // stopped: the bell has no listener again
    assert_eq!(client::connect(&root).err(), Some(Absent::NoWorker));
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_second_worker_on_the_same_spool_stands_down() {
    let root = spool("two");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut dev = FakeDevice::new(BOTH, Fault::None);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let r = wj_gpu_worker::worker::serve_with(&root, &mut dev, &Caps::default(), &stop).expect("serve");
    assert!(matches!(r, Stopped::AlreadyServing), "{r:?}");
}

#[test]
fn a_spool_path_through_a_symlink_is_refused() {
    let root = spool("link");
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    symlink(&real, root.join("alias")).unwrap();
    let mut dev = FakeDevice::new(BOTH, Fault::None);
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(wj_gpu_worker::worker::serve_with(&root.join("alias"), &mut dev, &Caps::default(), &stop).is_err());
}

fn chmod(p: &Path, mode: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A spool directory its group or others can write is refused, by the worker and by the client.
#[test]
fn a_spool_folder_others_can_write_is_refused() {
    let root = spool("mode");
    // `stop` is already set: a spool that is accepted returns at once, so this never hangs
    let serve = || {
        let mut dev = FakeDevice::new(BOTH, Fault::None);
        wj_gpu_worker::worker::serve_with(&root, &mut dev, &Caps::default(), &std::sync::atomic::AtomicBool::new(true))
    };
    assert!(matches!(serve(), Ok(Stopped::Asked)), "a private spool is served");
    for dir in [root.clone(), root.join("in"), root.join("out"), root.join("ring")] {
        for mode in [0o720, 0o702, 0o777] {
            chmod(&dir, mode);
            let e = serve().expect_err(&format!("{} at {mode:o} was served", dir.display()));
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(e.to_string().contains("writable by its group or by others"), "{e}");
        }
        chmod(&dir, 0o755);
        assert!(matches!(serve(), Ok(Stopped::Asked)), "readable by others is fine");
        chmod(&dir, 0o700);
    }
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    chmod(&root, 0o770);
    assert_eq!(client::connect(&root).err(), Some(Absent::NoSpool));
}

#[test]
fn a_spool_the_worker_makes_is_private() {
    let root = spool("made").join("new");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
}

/// Plant a file in `in/` and ring the bell; return whether a result for it appeared.
fn plant(root: &Path, name: &str, make: impl FnOnce(&Path)) -> bool {
    make(&root.join("in").join(name));
    let d = wj_gpu_worker::spool::open_dir(root).unwrap();
    wj_gpu_worker::spool::ring(&d, "bell").unwrap();
    let res = root.join("out").join(name.replace(".job", ".res"));
    for _ in 0..200 {
        if res.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn s1_symlinked_and_hardlinked_job_files_are_never_read() {
    let root = spool("s1");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let secret = root.join("secret.job.bytes");
    std::fs::write(&secret, proto::encode_job(&saxpy(Width::F32, 4))).unwrap();
    assert!(!plant(&root, "evil-1.job", |p| symlink(&secret, p).unwrap()), "a symlinked job was answered");
    assert!(!plant(&root, "evil-2.job", |p| std::fs::hard_link(&secret, p).unwrap()), "a hardlinked job was answered");
    assert!(secret.exists(), "the link target is untouched");
    // a plain file of the same bytes is served (the test can tell an answer from none)
    let bytes = std::fs::read(&secret).unwrap();
    assert!(plant(&root, "good-3.job", |p| std::fs::write(p, &bytes).unwrap()));
}

/// F3: one bad spool entry (a job file of mode 000, a socket, a directory, a result name that is a directory) is
/// refused and skipped; the worker carries on and answers the next good job.
#[test]
fn f3_one_bad_spool_entry_does_not_stop_the_worker() {
    let root = spool("f3");
    let w = start(&root, Fault::None, BOTH, Caps::default());
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    let inq = root.join("in");
    // names sort before `good-9.job`, so each is met first
    std::fs::write(inq.join("bad1-1.job"), &bytes).unwrap();
    std::fs::set_permissions(inq.join("bad1-1.job"), std::fs::Permissions::from_mode(0)).unwrap();
    // a socket (binding one is refused inside some sandboxes: then this entry is simply absent) and a FIFO
    let _sock = std::os::unix::net::UnixListener::bind(inq.join("bad2-1.job")).ok();
    let fifo = std::ffi::CString::new(inq.join("bad5-1.job").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0, "mkfifo");
    std::fs::create_dir(inq.join("bad3-1.job")).unwrap();
    // a good job whose result name is a directory in out/
    std::fs::create_dir(root.join("out").join("bad4-1.res")).unwrap();
    std::fs::write(inq.join("bad4-1.job"), &bytes).unwrap();
    assert!(plant(&root, "good-9.job", |p| std::fs::write(p, &bytes).unwrap()), "the worker stopped serving after a bad entry");
    let got = proto::decode_reply(&std::fs::read(root.join("out").join("good-9.res")).unwrap(), Expect::Run { width: Width::F32, n: 4 }).unwrap();
    assert!(matches!(got, Reply::Ok { .. }));
    assert!(!root.join("out").join("bad2-1.res").exists() && !root.join("out").join("bad3-1.res").exists() && !root.join("out").join("bad5-1.res").exists(), "a socket, directory or FIFO was answered");
    assert!(root.join("out").join("bad4-1.res").is_dir(), "the directory in out/ is untouched");
    assert!(matches!(w.stop(), Ok(Stopped::Asked)), "the worker was still serving");
}

/// F4: faults a client causes (a deadline it set to nothing, a job too short for the device) are job errors and never
/// count towards the worker's device-error stop.
#[test]
fn f4_client_caused_timeouts_do_not_count_as_device_faults() {
    let root = spool("f4");
    let w = start(&root, Fault::Delay(5), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    for _ in 0..5 {
        let mut j = saxpy(Width::F32, 4);
        j.deadline_ms = 0;
        assert_eq!(c.submit(&j), Ok(Reply::Err(Code::Timeout)));
    }
    assert!(matches!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Ok { .. })), "the worker still serves after client-caused timeouts");
    assert!(matches!(w.stop(), Ok(Stopped::Asked)));
}

/// F4: a timeout under the worker's own cap is the device's fault and still counts.
#[test]
fn f4_a_timeout_under_the_workers_own_cap_counts() {
    let root = spool("f4cap");
    let caps = Caps { max_job_ms: 20, ..Caps::default() };
    let w = start(&root, Fault::Delay(100), BOTH, caps);
    let mut c = client::connect(&root).expect("connect");
    for _ in 0..3 {
        assert_eq!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Err(Code::Timeout)));
    }
    assert!(matches!(w.stop(), Ok(Stopped::DeviceFailed)));
}

#[test]
fn s2_swapping_out_for_a_symlink_after_start_redirects_nothing() {
    let root = spool("s2");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(root.join("out"), root.join("out.old")).unwrap();
    symlink(&elsewhere, root.join("out")).unwrap();
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    std::fs::write(root.join("in").join("swap-1.job"), &bytes).unwrap();
    let d = wj_gpu_worker::spool::open_dir(&root).unwrap();
    wj_gpu_worker::spool::ring(&d, "bell").unwrap();
    let kept = root.join("out.old").join("swap-1.res");
    for _ in 0..200 {
        if kept.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(kept.exists(), "the result went to the directory opened at start");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "nothing was written through the swapped link");
}

#[test]
fn s3_a_client_bell_that_is_not_a_fifo_is_not_written() {
    let root = spool("s3");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let fake_bell = root.join("ring").join("victim.bell");
    std::fs::write(&fake_bell, b"").unwrap();
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    assert!(plant(&root, "victim-1.job", |p| std::fs::write(p, &bytes).unwrap()));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(std::fs::metadata(&fake_bell).unwrap().len(), 0, "the worker wrote into a regular file posing as a bell");
}

fn reply_of(root: &Path, name: &str, bytes: &[u8], w: Width, n: u32) -> Reply {
    assert!(plant(root, name, |p| std::fs::write(p, bytes).unwrap()), "no result for {name}");
    let b = std::fs::read(root.join("out").join(name.replace(".job", ".res"))).unwrap();
    proto::decode_reply(&b, Expect::Run { width: w, n }).expect("decodes")
}

#[test]
fn c1_every_cap_fails_closed_exactly_past_its_limit() {
    let root = spool("c1");
    let j = saxpy(Width::F64, 8);
    let bytes = proto::encode_job(&j);
    let caps = Caps { max_job_bytes: bytes.len() as u64, max_ops: 6, max_bufs: 2, max_unis: 1, max_lanes: 8, max_elems: 8, ..Caps::default() };
    let _w = start(&root, Fault::None, BOTH, caps);
    assert!(matches!(reply_of(&root, "cap-1.job", &bytes, Width::F64, 8), Reply::Ok { .. }), "exactly at every limit is served");
    let mut big = j.clone();
    kernel_mut(&mut big).n = 9;
    if let Data::Float(v) = &mut kernel_mut(&mut big).bufs[0].data {
        v.push(0.0);
    }
    assert_eq!(reply_of(&root, "cap-2.job", &proto::encode_job(&big), Width::F64, 9), Reply::Err(Code::Cap));
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(reply_of(&root, "cap-3.job", &long, Width::F64, 8), Reply::Err(Code::Cap), "one byte over the size cap");
}

#[test]
fn c1_one_client_cannot_flood_the_queue() {
    let root = spool("busy");
    let caps = Caps { max_inflight_per_client: 2, ..Caps::default() };
    let _w = start(&root, Fault::Delay(0), BOTH, caps);
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    // queue three jobs of one client before ringing once
    for s in 1..=3 {
        std::fs::write(root.join("in").join(format!("flood-{s}.job")), &bytes).unwrap();
    }
    let d = wj_gpu_worker::spool::open_dir(&root).unwrap();
    wj_gpu_worker::spool::ring(&d, "bell").unwrap();
    let res = |s: u32| root.join("out").join(format!("flood-{s}.res"));
    for _ in 0..400 {
        if res(3).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let r3 = proto::decode_reply(&std::fs::read(res(3)).unwrap(), Expect::Run { width: Width::F32, n: 4 }).unwrap();
    assert_eq!(r3, Reply::Err(Code::Busy));
    assert!(matches!(proto::decode_reply(&std::fs::read(res(1)).unwrap(), Expect::Run { width: Width::F32, n: 4 }).unwrap(), Reply::Ok { .. }));
}

#[test]
fn f1_device_faults_become_job_errors_and_the_worker_stops_after_three() {
    let root = spool("f1");
    let w = start(&root, Fault::LoseDevice, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    for _ in 0..3 {
        assert_eq!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Err(Code::DeviceLost)));
    }
    assert!(matches!(w.stop(), Ok(Stopped::DeviceFailed)), "three device errors stop the worker");
}

#[test]
fn f1_a_slow_device_times_out_as_a_job_error() {
    let root = spool("slow");
    let _w = start(&root, Fault::Delay(300), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let mut j = saxpy(Width::F32, 4);
    j.deadline_ms = 50;
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::Timeout)));
}

#[test]
fn f1_a_width_the_device_did_not_pass_is_refused() {
    let root = spool("width");
    let _w = start(&root, Fault::None, Admitted { f32: true, f64: false }, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert!(!c.admits(Width::F64));
    assert_eq!(c.submit(&saxpy(Width::F64, 4)), Ok(Reply::Err(Code::WidthNotAdmitted)));
    assert!(matches!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Ok { .. })));
}

#[test]
fn f1_faults_reach_the_client_as_data_it_can_check() {
    let root = spool("corrupt");
    let _w = start(&root, Fault::CorruptLane(2), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let j = saxpy(Width::F32, 8);
    let got = ok(c.submit(&j).unwrap());
    assert_ne!(got[0][2].to_bits(), reference(&j)[0][2].to_bits(), "the corrupt lane differs");
    drop(_w);
    let root = spool("flag");
    let _w = start(&root, Fault::FlagEvery(3), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    match c.submit(&saxpy(Width::F32, 9)).unwrap() {
        Reply::Ok { flagged, flags, .. } => assert_eq!((flagged, flags), (3, vec![0, 3, 6])),
        r => panic!("{r:?}"),
    }
}

#[test]
fn f2_panel_jobs_and_garbage_get_fixed_errors() {
    let root = spool("f2");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut b = proto::encode_job(&saxpy(Width::F32, 4));
    b[6] = 2;
    assert_eq!(reply_of(&root, "panel-1.job", &b, Width::F32, 4), Reply::Err(Code::Unsupported));
    assert_eq!(reply_of(&root, "junk-1.job", b"not a job at all", Width::F32, 4), Reply::Err(Code::Malformed));
    let mut bad = saxpy(Width::F32, 4);
    kernel_mut(&mut bad).ops[2] = Op::F(FOp::Mul, 0, Some(5));
    assert_eq!(reply_of(&root, "ir-1.job", &proto::encode_job(&bad), Width::F32, 4), Reply::Err(Code::InvalidIr));
}

#[test]
fn a_timed_out_client_never_trusts_a_late_result() {
    let root = spool("late");
    let _w = start(&root, Fault::Delay(1400), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let mut j = saxpy(Width::F32, 4);
    j.deadline_ms = 100; // the client waits 100 ms plus its margin; the device answers after 1.4 s
    assert_eq!(c.submit(&j), Err(Failure::Timeout));
}

/// N1: the worker crate reaches no network, no other program and no environment-driven path (T7). The one
/// environment read is `main.rs`'s refusal to start with a `DYLD_*` variable set.
#[test]
fn n1_the_worker_source_has_no_network_process_or_env_reads() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = ["std::net", "TcpStream", "UdpSocket", "UnixStream", "UnixListener", "process::Command", "Command::new", "env::var(", "env::var_os(", "dlopen", "libloading"];
    let mut hits = Vec::new();
    for e in std::fs::read_dir(&src).unwrap() {
        let p = e.unwrap().path();
        let text = std::fs::read_to_string(&p).unwrap();
        for f in forbidden {
            if text.contains(f) {
                hits.push(format!("{}: {f}", p.display()));
            }
        }
        let vars = text.matches("env::vars_os()").count();
        let allowed = usize::from(p.ends_with("main.rs"));
        if vars > allowed {
            hits.push(format!("{}: env::vars_os() outside the DYLD refusal", p.display()));
        }
    }
    assert!(hits.is_empty(), "forbidden reach in the worker crate:\n{}", hits.join("\n"));
}

// Resident buffers: the job kinds, the per-client namespace, the caps and the fake device's faults.

/// A worker whose fake device reports how many elements it holds.
fn start_counting(root: &Path, fault: Fault, caps: Caps) -> (Handle, Arc<AtomicU64>) {
    let dev = FakeDevice::new(BOTH, fault);
    let held = dev.held_elems.clone();
    (Handle::spawn(root, Box::new(dev), caps).expect("worker starts"), held)
}

fn send(c: &mut Client, request: Request) -> Reply {
    c.submit(&Job { deadline_ms: 5_000, request }).expect("result")
}

fn floats(n: usize) -> Data {
    Data::Float((0..n).map(|i| i as f64 + 0.5).collect())
}

fn upload(c: &mut Client, name: u64, data: Data) -> Reply {
    send(c, Request::Upload { width: Width::F32, upload: Upload { name, data } })
}

fn read(c: &mut Client, name: u64, n: u64) -> Reply {
    send(c, Request::Read { name, lo: 0, n })
}

fn release(c: &mut Client, name: u64) -> Reply {
    send(c, Request::Release { names: vec![name] })
}

fn got(data: Data) -> Reply {
    Reply::Data { width: Width::F32, data }
}

/// `saxpy` with both buffers resident under names 1 (read) and 2 (written), and the uploads that fill them.
fn resident_saxpy(n: usize) -> (Vec<Upload>, Job) {
    let mut j = saxpy(Width::F32, n);
    let uploads = kernel_mut(&mut j)
        .bufs
        .iter_mut()
        .zip(1u64..)
        .map(|(b, name)| {
            let held = Data::Resident { name, kind: b.data.kind(), len: b.data.len() as u64 };
            Upload { name, data: std::mem::replace(&mut b.data, held) }
        })
        .collect();
    (uploads, j)
}

fn with_uploads(mut j: Job, new: Vec<Upload>) -> Job {
    if let Request::Run { uploads, .. } = &mut j.request {
        *uploads = new;
    }
    j
}

#[test]
fn a_resident_run_matches_inline_and_keeps_what_it_wrote() {
    let root = spool("res");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let inline = saxpy(Width::F32, 100);
    let want = reference(&inline);
    let (uploads, j) = resident_saxpy(100);
    let first = c.submit(&with_uploads(j.clone(), uploads.clone())).expect("result");
    assert_eq!(ok(first), want, "uploads and the run in one job");
    assert_eq!(read(&mut c, 2, 100), got(Data::Float(want[0].clone())), "the written buffer keeps the result");
    assert_eq!(read(&mut c, 1, 100), got(uploads[0].data.clone()), "the read buffer is unchanged");
    assert_eq!(send(&mut c, Request::Read { name: 2, lo: 7, n: 3 }), got(Data::Float(want[0][7..10].to_vec())));
    // the second launch reads what the first one wrote
    let mut again = inline;
    kernel_mut(&mut again).bufs[1].data = Data::Float(want[0].clone());
    assert_eq!(ok(c.submit(&j).expect("result")), reference(&again));
    for bad in [(0, 0), (99, 2), (u64::MAX, 2)] {
        assert_eq!(send(&mut c, Request::Read { name: 2, lo: bad.0, n: bad.1 }), Reply::Err(Code::Malformed), "{bad:?}");
    }
    let ints = Data::Int(vec![-1, 2, 3]);
    assert_eq!(upload(&mut c, 9, ints.clone()), Reply::Done);
    assert_eq!(read(&mut c, 9, 3), got(ints));
}

#[test]
fn a_wrong_declaration_or_an_aliased_written_buffer_is_refused() {
    let root = spool("decl");
    let (_w, held) = start_counting(&root, Fault::None, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let (uploads, j) = resident_saxpy(8);
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::UnknownBuffer)), "nothing uploaded yet");
    let mut long = j.clone();
    kernel_mut(&mut long).bufs[0].data = Data::Resident { name: 1, kind: kir::BufKind::Float, len: 9 };
    assert_eq!(c.submit(&with_uploads(long, uploads.clone())), Ok(Reply::Err(Code::InvalidIr)), "a longer length than held");
    let mut alias = j.clone();
    kernel_mut(&mut alias).bufs[0].data = Data::Resident { name: 2, kind: kir::BufKind::Float, len: 8 };
    assert_eq!(c.submit(&with_uploads(alias, uploads.clone())), Ok(Reply::Err(Code::InvalidIr)), "one buffer read and written");
    assert_eq!(held.load(Ordering::SeqCst), 0, "a refused run keeps nothing");
    for (name, data) in uploads.iter().map(|u| (u.name, u.data.clone())) {
        let at_f64 = Request::Upload { width: Width::F64, upload: Upload { name, data } };
        assert_eq!(send(&mut c, at_f64), Reply::Done);
    }
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::InvalidIr)), "floats held at f64 are not an f32 buffer");
}

#[test]
fn one_client_cannot_read_release_or_bind_anothers_buffer() {
    let root = spool("ns");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut a = client::connect(&root).expect("connect");
    let mut b = client::connect(&root).expect("connect");
    let (uploads, j) = resident_saxpy(8);
    for u in &uploads {
        assert_eq!(upload(&mut a, u.name, u.data.clone()), Reply::Done);
    }
    assert_eq!(read(&mut b, 1, 8), Reply::Err(Code::UnknownBuffer), "another client read the buffer");
    assert_eq!(release(&mut b, 1), Reply::Err(Code::UnknownBuffer), "another client released the buffer");
    assert_eq!(b.submit(&j), Ok(Reply::Err(Code::UnknownBuffer)), "another client bound the buffer");
    assert_eq!(upload(&mut b, 1, floats(3)), Reply::Done, "the same name is b's own");
    assert_eq!(read(&mut a, 1, 8), got(uploads[0].data.clone()), "a's buffer changed");
}

#[test]
fn a_release_frees_the_buffer() {
    let root = spool("rel");
    let (_w, held) = start_counting(&root, Fault::None, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done);
    assert_eq!(upload(&mut c, 2, floats(4)), Reply::Done);
    assert_eq!(upload(&mut c, 2, floats(5)), Reply::Done, "replaced");
    assert_eq!(held.load(Ordering::SeqCst), 13, "the replaced buffer is freed");
    assert_eq!(release(&mut c, 1), Reply::Done);
    assert_eq!(read(&mut c, 1, 8), Reply::Err(Code::UnknownBuffer), "read after release");
    assert_eq!(held.load(Ordering::SeqCst), 5, "the device still holds the released buffer");
    assert_eq!(send(&mut c, Request::Release { names: vec![1, 2] }), Reply::Err(Code::UnknownBuffer), "1 is gone");
    assert_eq!(held.load(Ordering::SeqCst), 0, "the names it did hold are freed all the same");
}

#[test]
fn a_client_that_left_has_its_buffers_freed() {
    let root = spool("gone");
    let (_w, held) = start_counting(&root, Fault::None, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done);
    drop(c);
    for _ in 0..400 {
        if held.load(Ordering::SeqCst) == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("a departed client's buffer is still held");
}

/// A look at a bell that fails for another reason than "nobody there" (here the bell's mode refuses the open) frees
/// nothing.
#[test]
fn a_bell_that_cannot_be_opened_keeps_its_clients_buffers() {
    let root = spool("shut");
    let (_w, held) = start_counting(&root, Fault::None, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done);
    let bell = std::fs::read_dir(root.join("ring")).unwrap().next().expect("one bell").unwrap().path();
    chmod(&bell, 0);
    // two answered jobs: the second is served by a pass that began, and looked at every bell, after the chmod
    let mut other = client::connect(&root).expect("connect");
    for _ in 0..2 {
        assert_eq!(read(&mut other, 1, 1), Reply::Err(Code::UnknownBuffer));
    }
    assert_eq!(held.load(Ordering::SeqCst), 8, "a listening client lost its buffers");
    chmod(&bell, 0o600);
    assert_eq!(read(&mut c, 1, 8), got(floats(8)));
}

/// An integer declaration does not bind a float buffer of the same length. The kernel never loads it, so only the
/// worker's declaration check can refuse the job.
#[test]
fn a_declaration_of_the_other_kind_is_refused() {
    let root = spool("kind");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done);
    let mut j = saxpy(Width::F32, 8);
    let k = kernel_mut(&mut j);
    k.ops = vec![Op::ConstF(1.0), Op::Store(1, 0)];
    k.bufs[0].data = Data::Resident { name: 1, kind: kir::BufKind::Float, len: 8 };
    assert!(matches!(c.submit(&j), Ok(Reply::Ok { .. })), "the true declaration runs");
    kernel_mut(&mut j).bufs[0].data = Data::Resident { name: 1, kind: kir::BufKind::Int, len: 8 };
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::InvalidIr)));
}

#[test]
fn resident_byte_cap_per_client() {
    let root = spool("capb");
    let (_w, held) = start_counting(&root, Fault::None, Caps { max_resident_bytes: 32, ..Caps::default() });
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(9)), Reply::Err(Code::Cap), "36 bytes over a 32 byte cap");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done);
    assert_eq!(upload(&mut c, 2, floats(1)), Reply::Err(Code::Cap), "the cap is on the sum");
    assert_eq!(upload(&mut c, 1, floats(8)), Reply::Done, "replacing is not adding");
    let (uploads, j) = resident_saxpy(8);
    assert_eq!(c.submit(&with_uploads(j, uploads)), Ok(Reply::Err(Code::Cap)), "uploads in a run are capped");
    assert_eq!(held.load(Ordering::SeqCst), 8, "a refused job keeps nothing");
}

#[test]
fn resident_buffer_count_cap_per_client() {
    let root = spool("capn");
    let _w = start(&root, Fault::None, BOTH, Caps { max_resident_bufs: 2, ..Caps::default() });
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 1, floats(1)), Reply::Done);
    assert_eq!(upload(&mut c, 2, floats(1)), Reply::Done);
    assert_eq!(upload(&mut c, 3, floats(1)), Reply::Err(Code::Cap), "a third buffer");
    assert_eq!(release(&mut c, 1), Reply::Done);
    assert_eq!(upload(&mut c, 3, floats(1)), Reply::Done);
}

#[test]
fn resident_total_cap_across_clients() {
    let root = spool("capt");
    let _w = start(&root, Fault::None, BOTH, Caps { max_resident_total_bytes: 48, ..Caps::default() });
    let mut a = client::connect(&root).expect("connect");
    let mut b = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut a, 1, floats(8)), Reply::Done);
    assert_eq!(upload(&mut b, 1, floats(8)), Reply::Err(Code::Cap), "64 bytes over a 48 byte total");
    assert_eq!(upload(&mut b, 1, floats(4)), Reply::Done);
}

#[test]
fn a_lost_device_forgets_every_name_and_nothing_is_retried() {
    let root = spool("lost");
    let (_w, held) = start_counting(&root, Fault::LoseAfter(1), Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let mut other = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut other, 1, floats(2)), Reply::Done);
    let (uploads, j) = resident_saxpy(8);
    assert!(matches!(c.submit(&with_uploads(j.clone(), uploads.clone())), Ok(Reply::Ok { .. })));
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::DeviceLost)));
    assert_eq!(held.load(Ordering::SeqCst), 0);
    assert_eq!(read(&mut c, 1, 8), Reply::Err(Code::UnknownBuffer));
    assert_eq!(read(&mut other, 1, 2), Reply::Err(Code::UnknownBuffer), "every client's buffers went with the device");
    assert!(matches!(c.submit(&with_uploads(j, uploads)), Ok(Reply::Ok { .. })), "uploading again works");
}

#[test]
fn a_timeout_at_the_workers_cap_destroys_the_device_state() {
    let root = spool("cap-t");
    let (_w, held) = start_counting(&root, Fault::Delay(100), Caps { max_job_ms: 20, ..Caps::default() });
    let mut c = client::connect(&root).expect("connect");
    assert_eq!(upload(&mut c, 7, floats(2)), Reply::Done);
    assert_eq!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Err(Code::Timeout)));
    assert_eq!(read(&mut c, 7, 2), Reply::Err(Code::UnknownBuffer));
    assert_eq!(held.load(Ordering::SeqCst), 0);
}

#[test]
fn a_failed_run_drops_what_it_would_have_written() {
    let root = spool("fail");
    let _w = start(&root, Fault::Delay(5), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let (uploads, mut j) = resident_saxpy(8);
    for u in &uploads {
        assert_eq!(upload(&mut c, u.name, u.data.clone()), Reply::Done);
    }
    j.deadline_ms = 0; // the client's own deadline: the job fails, the device stays
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::Timeout)));
    assert_eq!(read(&mut c, 2, 8), Reply::Err(Code::UnknownBuffer), "the written buffer's contents are unknown");
    assert_eq!(read(&mut c, 1, 8), got(uploads[0].data.clone()), "the read buffer is intact");
}

#[test]
fn a_restart_answers_unknown_buffer() {
    let root = spool("restart");
    let _w = start(&root, Fault::Restart(1), BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let (uploads, j) = resident_saxpy(8);
    assert!(matches!(c.submit(&with_uploads(j.clone(), uploads.clone())), Ok(Reply::Ok { .. })));
    assert_eq!(c.submit(&j), Ok(Reply::Err(Code::UnknownBuffer)));
    assert!(matches!(c.submit(&with_uploads(j.clone(), uploads)), Ok(Reply::Ok { .. })));
    assert!(matches!(c.submit(&j), Ok(Reply::Ok { .. })), "one restart only");
}

#[test]
fn a_failed_read_back_leaves_the_buffer_held() {
    let root = spool("readf");
    let _w = start(&root, Fault::ReadFails, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let (uploads, j) = resident_saxpy(8);
    assert!(matches!(c.submit(&with_uploads(j.clone(), uploads)), Ok(Reply::Ok { .. })));
    assert_eq!(read(&mut c, 2, 8), Reply::Err(Code::OutOfMemory));
    assert!(matches!(c.submit(&j), Ok(Reply::Ok { .. })), "the buffers are still bound");
}
