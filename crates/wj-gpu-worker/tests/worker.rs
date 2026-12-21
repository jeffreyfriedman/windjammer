//! The worker and its client end to end on a temporary spool, with the fake device (design `interp-gpu-worker.md`
//! §3.3 gates S1-S3, C1, F1, F2, N1 and §5 P2). Each security control has a test that fails when the control is
//! removed; `scripts/verify-gpu-worker-mutations.sh` removes each in turn and checks the test turns red.
use std::path::{Path, PathBuf};
use std::time::Duration;
use wj_gpu_worker::caps::Caps;
use wj_gpu_worker::client::{self, Absent, Failure};
use wj_gpu_worker::fake::{FakeDevice, Fault};
use wj_gpu_worker::kir::{self, Buf, Data, FOp, Kernel, Op, Uni, Width};
use wj_gpu_worker::proto::{self, Code, Job, Reply};
use wj_gpu_worker::worker::{Admitted, Handle, Stopped};

const BOTH: Admitted = Admitted { f32: true, f64: true };

/// A symlink to a file, or `false` when this account may not make one (Windows without developer mode or admin).
#[cfg(unix)]
fn link_file(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

/// A symlink to a file, or `false` when this account may not make one (Windows without developer mode or admin).
#[cfg(windows)]
fn link_file(target: &Path, link: &Path) -> bool {
    let made = std::os::windows::fs::symlink_file(target, link).is_ok();
    // CI runners hold the privilege: there the case must run, never be skipped (`gpu-windows` sets this)
    assert!(made || std::env::var_os("WJ_REQUIRE_SYMLINK").is_none(), "WJ_REQUIRE_SYMLINK is set but no file symlink could be made");
    if !made {
        eprintln!("NOTE: no file symlink could be made here (the account lacks the symlink privilege): the symlinked-file case was NOT exercised; a CI run with the privilege covers it");
    }
    made
}

/// Whether a file symlink must have been made for the symlinked-job case to count: always on unix, optional on Windows.
#[cfg(unix)]
const FILE_SYMLINK_REQUIRED: bool = true;
#[cfg(windows)]
const FILE_SYMLINK_REQUIRED: bool = false;

/// A link to a directory: a symlink.
#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A link to a directory: a symlink, or on Windows (where symlinks need a privilege) a junction, which needs none.
#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    if std::os::windows::fs::symlink_dir(target, link).is_err() {
        let st = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(link).arg(target).output().unwrap();
        if !st.status.success() {
            eprintln!("NOTE: neither a directory symlink nor a junction could be made here: the link cases cannot run");
        }
        assert!(st.status.success(), "mklink /J: {}", String::from_utf8_lossy(&st.stdout));
    }
}

/// An entry the worker cannot open: mode 000.
#[cfg(unix)]
fn unopenable_job(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    None
}

/// An entry the worker cannot open: held by this process with no sharing, until the returned handle drops.
#[cfg(windows)]
fn unopenable_job(path: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    Some(std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(path).expect("hold bad1-1.job with no sharing"))
}

/// A socket (binding one is refused inside some sandboxes: then the entry is simply absent) and a FIFO in `inq`.
#[cfg(unix)]
fn socket_and_fifo(inq: &Path) -> Option<std::os::unix::net::UnixListener> {
    let sock = std::os::unix::net::UnixListener::bind(inq.join("bad2-1.job")).ok();
    let fifo = std::ffi::CString::new(inq.join("bad5-1.job").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0, "mkfifo");
    sock
}

/// Windows has neither sockets in the spool nor FIFOs: nothing to plant.
#[cfg(windows)]
fn socket_and_fifo(_inq: &Path) -> Option<std::fs::File> {
    None
}

fn spool(tag: &str) -> PathBuf {
    let base = std::fs::canonicalize(std::env::temp_dir()).expect("temp dir");
    let p = base.join(format!("wjgw-{}-{}-{}", tag, std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
    std::fs::create_dir_all(&p).expect("spool");
    p
}

fn start(root: &Path, fault: Fault, admitted: Admitted, caps: Caps) -> Handle {
    Handle::spawn(root, Box::new(FakeDevice::new(admitted, fault)), caps).expect("worker starts")
}

fn saxpy(width: Width, n: usize) -> Job {
    let r = |x: f64| if width == Width::F32 { x as f32 as f64 } else { x };
    Job {
        deadline_ms: 5_000,
        kernel: Kernel {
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
    }
}

/// The reference answer: the kernel IR's own semantics, lanes `lo..lo+n` of each written buffer.
fn reference(j: &Job) -> Vec<Vec<f64>> {
    let k = &j.kernel;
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

/// A dead worker is distinguishable from a live one by `alive`, on every OS: a bell nobody ever opened has no listener,
/// the same bell held by a listener has one. (A mutant that makes `alive` always true, or always false, turns this red;
/// the connect test above cannot tell, because a missing status file already answers NoWorker.) A fresh bell is used,
/// not a stopped worker's, so no forked child can be holding a copy.
#[test]
fn no_worker_is_reported_by_alive_until_somebody_listens() {
    let root = spool("alive");
    let dir = wj_gpu_worker::spool::open_dir(&root).unwrap();
    wj_gpu_worker::spool::make_fifo(&dir, "dead.bell").unwrap();
    assert!(!wj_gpu_worker::spool::alive(&dir, "dead.bell"), "a bell nobody listens on is alive");
    let _l = wj_gpu_worker::spool::listen(&dir, "dead.bell").unwrap();
    assert!(wj_gpu_worker::spool::alive(&dir, "dead.bell"), "a held bell is not alive");
    assert!(!wj_gpu_worker::spool::alive(&dir, "missing.bell"), "a missing bell is alive");
}

/// The end state of the intermittent failure, made deterministic. Another thread of the test binary starts a program
/// (`every_command_refuses_a_dyld_variable`) while a worker is up; between fork and exec the child holds a copy of the
/// worker's bell descriptor, so after the worker stops somebody still listens on the bell while the status file is
/// already gone. That is not a bad worker: nobody is serving.
#[test]
fn a_bell_held_open_by_a_stranger_after_the_worker_stopped_is_still_no_worker() {
    let root = spool("held");
    let w = start(&root, Fault::None, BOTH, Caps::default());
    let dir = wj_gpu_worker::spool::open_dir(&root).unwrap();
    let stranger = wj_gpu_worker::spool::listen(&dir, "bell").unwrap(); // what a forked child holds
    drop(w);
    assert!(wj_gpu_worker::spool::alive(&dir, "bell"), "the stranger keeps the bell open");
    assert!(!root.join("status").exists());
    assert_eq!(client::connect(&root).err(), Some(Absent::NoWorker));
    assert_eq!(client::peek_status(&root).err(), Some(Absent::NoWorker));
    drop(stranger);
}

/// A status file that is there but of another protocol version stays a bad status (not "no worker").
#[test]
fn a_status_of_another_version_is_a_bad_status() {
    let root = spool("badstatus");
    let w = start(&root, Fault::None, BOTH, Caps::default());
    std::fs::write(root.join("status"), "version=0\n").unwrap();
    assert_eq!(client::connect(&root).err(), Some(Absent::BadStatus));
    assert_eq!(client::peek_status(&root).err(), Some(Absent::BadStatus));
    drop(w);
}

/// `connect` reads the status the way `peek_status` does: through the opened spool, a small regular file of this user,
/// never re-resolved by name. A valid status padded past the 4 KiB cap is refused by both.
#[test]
fn connect_reads_the_status_through_the_spool_with_the_same_cap_as_peek() {
    let root = spool("bigstatus");
    let w = start(&root, Fault::None, BOTH, Caps::default());
    let good = std::fs::read_to_string(root.join("status")).unwrap();
    std::fs::write(root.join("status"), format!("{good}{}\n", "x".repeat(5000))).unwrap();
    assert_eq!(client::peek_status(&root).err(), Some(Absent::BadStatus));
    assert_eq!(client::connect(&root).err(), Some(Absent::BadStatus));
    drop(w);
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
    link_dir(&real, &root.join("alias"));
    let mut dev = FakeDevice::new(BOTH, Fault::None);
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(wj_gpu_worker::worker::serve_with(&root.join("alias"), &mut dev, &Caps::default(), &stop).is_err());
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
    // a symlinked job (where this account can make one: Windows needs a privilege for it)
    let mut linked = false;
    let answered = plant(&root, "evil-1.job", |p| linked = link_file(&secret, p));
    assert!(!answered, "a symlinked job was answered");
    assert!(linked || !FILE_SYMLINK_REQUIRED, "no symlink could be made");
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
    // an entry that cannot be opened: mode 000 (unix), or held open by another process with no sharing (Windows)
    std::fs::write(inq.join("bad1-1.job"), &bytes).unwrap();
    let _held = unopenable_job(&inq.join("bad1-1.job"));
    // a socket and a FIFO (unix only)
    let _sock = socket_and_fifo(&inq);
    std::fs::create_dir(inq.join("bad3-1.job")).unwrap();
    // a good job whose result name is a directory in out/
    std::fs::create_dir(root.join("out").join("bad4-1.res")).unwrap();
    std::fs::write(inq.join("bad4-1.job"), &bytes).unwrap();
    assert!(plant(&root, "good-9.job", |p| std::fs::write(p, &bytes).unwrap()), "the worker stopped serving after a bad entry");
    let got = proto::decode_reply(&std::fs::read(root.join("out").join("good-9.res")).unwrap(), (Width::F32, 4)).unwrap();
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

#[cfg(unix)]
#[test]
fn s2_swapping_out_for_a_symlink_after_start_redirects_nothing() {
    let root = spool("s2");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(root.join("out"), root.join("out.old")).unwrap();
    link_dir(&elsewhere, &root.join("out"));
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

/// S2 on Windows: the worker holds `out/` open without delete sharing, so it cannot be renamed away and replaced by a
/// link at all; a result lands in the directory opened at start and nothing is written anywhere else.
#[cfg(windows)]
#[test]
fn s2_a_directory_the_worker_holds_cannot_be_swapped_after_start() {
    let root = spool("s2");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert!(std::fs::rename(root.join("out"), root.join("out.old")).is_err(), "out/ was moved while the worker held it");
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    assert!(plant(&root, "swap-1.job", |p| std::fs::write(p, &bytes).unwrap()), "the result went to the directory opened at start");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0, "nothing was written elsewhere");
}

#[cfg(unix)]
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

/// S3 on Windows (a bell is a small regular file there): a file nobody has open is no bell, and the worker never
/// writes into it.
#[cfg(windows)]
#[test]
fn s3_a_bell_nobody_listens_on_is_not_written() {
    let root = spool("s3");
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let fake_bell = root.join("ring").join("victim.bell");
    std::fs::write(&fake_bell, b"").unwrap();
    let bytes = proto::encode_job(&saxpy(Width::F32, 4));
    assert!(plant(&root, "victim-1.job", |p| std::fs::write(p, &bytes).unwrap()));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(std::fs::metadata(&fake_bell).unwrap().len(), 0, "the worker wrote into a file nobody listens on");
}

fn reply_of(root: &Path, name: &str, bytes: &[u8], w: Width, n: u32) -> Reply {
    assert!(plant(root, name, |p| std::fs::write(p, bytes).unwrap()), "no result for {name}");
    let b = std::fs::read(root.join("out").join(name.replace(".job", ".res"))).unwrap();
    proto::decode_reply(&b, (w, n)).expect("decodes")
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
    big.kernel.n = 9;
    if let Data::Float(v) = &mut big.kernel.bufs[0].data {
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
    let r3 = proto::decode_reply(&std::fs::read(res(3)).unwrap(), (Width::F32, 4)).unwrap();
    assert_eq!(r3, Reply::Err(Code::Busy));
    assert!(matches!(proto::decode_reply(&std::fs::read(res(1)).unwrap(), (Width::F32, 4)).unwrap(), Reply::Ok { .. }));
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

/// A kernel the device cannot run reaches the client as its own code, never as "unsupported job kind", and it is
/// not a device fault: the worker keeps serving.
#[test]
fn f1_a_refused_kernel_is_device_unsupported_not_an_unsupported_job() {
    let root = spool("refuse");
    let w = start(&root, Fault::Refuse, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    for _ in 0..4 {
        assert_eq!(c.submit(&saxpy(Width::F32, 4)), Ok(Reply::Err(Code::DeviceUnsupported)));
    }
    assert_ne!(Code::DeviceUnsupported.text(), Code::Unsupported.text());
    assert!(matches!(w.stop(), Ok(Stopped::Asked)), "a refused kernel is not a device fault");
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
    bad.kernel.ops[2] = Op::F(FOp::Mul, 0, Some(5));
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

/// Every command refuses to start with a `DYLD_*` variable set, not only `serve`.
#[test]
fn every_command_refuses_a_dyld_variable() {
    for args in [&["serve"][..], &["status"], &["adapters"], &["--version"]] {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj-gpu-worker")).args(args).env("DYLD_INSERT_LIBRARIES", "").output().unwrap();
        assert_eq!(o.status.code(), Some(4), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("DYLD_"), "{args:?}");
    }
}

/// The test-only software-adapter switch is never reachable from `serve`: the one call site in `main.rs` is the
/// feature-gated `adapters` path, there is no flag for it, and the library reads no environment (N1).
#[test]
fn the_software_adapter_switch_is_not_reachable_from_serve() {
    let main = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    let serve_at = main.find("fn serve_at").expect("serve_at");
    let adapters = main.find("/// Every adapter").expect("adapters");
    let serve_part = &main[serve_at..adapters];
    assert!(!serve_part.contains("software"), "serve_at mentions the software adapter switch");
    assert!(main.matches("open_allowing_software").count() == 1, "open_allowing_software must have exactly one call site");
    // `adapters` takes software only when the build has the test feature; no argument can turn it on
    assert!(main.contains("[\"adapters\"] => adapters(cfg!(feature = \"software-adapter-for-tests\"))"), "adapters must tie software to the test feature alone");
    assert!(!main.contains("--allow-software-adapter"), "no flag may switch software adapters on");
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj-gpu-worker")).args(["adapters", "--allow-software-adapter"]).env_clear().output().unwrap();
    assert_eq!(o.status.code(), Some(2), "the retired flag is a usage error");
    // `GpuDevice::open` (the one `serve` uses) goes through the refusing entry point, never the software one
    let gpu = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gpu.rs")).unwrap();
    let open = &gpu[gpu.find("pub fn open() ").expect("GpuDevice::open")..gpu.find("fn with_runtime").expect("with_runtime")];
    assert!(open.contains("wj_gpu::open_hardware()") && !open.contains("software"), "GpuDevice::open must refuse software:\n{open}");
    // and `wj_gpu::open_hardware` is the refusing pair: `WgpuBackend::open` (hardware only) and `Device::new`
    let rt = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../wj-gpu-runtime/src/lib.rs")).unwrap();
    let at = rt.find("pub fn open_hardware()").expect("wj_gpu::open_hardware");
    let body = &rt[at..at + rt[at..].find("\n}").expect("end of open_hardware")];
    assert!(body.contains("WgpuBackend::open()") && body.contains("Device::new(") && !body.contains("software"), "wj_gpu::open_hardware must refuse software:\n{body}");
    // the worker names only our interface, never the backend module (a later backend swaps in behind it)
    assert!(!gpu.contains("wgpu_backend"), "the worker must not name wj_gpu::wgpu_backend");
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

/// The child half of `win_known_folder_not_env`: print the default root, nothing else that matters.
#[cfg(windows)]
#[test]
fn win_known_folder_child_prints_the_root() {
    if std::env::var_os("WJ_TEST_PRINT_ROOT").is_none() {
        return;
    }
    println!("ROOT={}", client::default_root().expect("a default root").display());
}

/// The default root comes from the known-folder API, not from the environment (design 3.2, 2): a child process with
/// `USERPROFILE`, `LOCALAPPDATA`, `APPDATA` and `HOME` pointed at a bogus directory must answer exactly what this
/// process does. (A child, because changing the environment here would leak into parallel tests.)
#[cfg(windows)]
#[test]
fn win_known_folder_not_env() {
    let bogus = spool("bogusenv");
    let ask = |env: &[(&str, &Path)]| -> String {
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "win_known_folder_child_prints_the_root", "--nocapture", "--test-threads=1"]).env("WJ_TEST_PRINT_ROOT", "1");
        for (k, v) in env {
            c.env(k, v);
        }
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().find_map(|l| l.find("ROOT=").map(|i| &l[i + "ROOT=".len()..])).unwrap_or_else(|| panic!("no ROOT line: {text}")).to_string()
    };
    let plain = ask(&[]);
    let moved = ask(&[("USERPROFILE", bogus.as_path()), ("LOCALAPPDATA", bogus.as_path()), ("APPDATA", bogus.as_path()), ("HOME", bogus.as_path())]);
    assert_eq!(plain, moved, "the root moved with the environment");
    assert!(!moved.to_ascii_lowercase().contains(&bogus.to_string_lossy().trim_start_matches(r"\\?\").to_ascii_lowercase()), "{moved}");
    assert!(moved.ends_with(r"windjammer\gpu-worker"), "{moved}");
    assert!(!moved.contains('/'), "mixed separators: {moved}");
}

/// A root written with mixed separators (`/` and `\`) and no verbatim prefix is served: the path check compares
/// components, not text (design 2.1).
#[cfg(windows)]
#[test]
fn win_mixed_separator_root_is_served() {
    let base = spool("mixed");
    let plain = base.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let root = PathBuf::from(format!("{plain}/gpu\\worker"));
    std::fs::create_dir_all(&root).unwrap();
    assert!(root.to_string_lossy().contains('/') && root.to_string_lossy().contains('\\'));
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let mut c = client::connect(&root).expect("connect");
    let j = saxpy(Width::F32, 64);
    let got = ok(c.submit(&j).expect("result"));
    assert_eq!(got.len(), reference(&j).len());
}

/// A root given in its 8.3 short form is a good root, and reaches the same spool as its long form. The test makes a
/// long name with a space so the volume gives it a short alias; on CI (where 8.3 names are on) no alias is a failure.
#[cfg(windows)]
#[test]
fn win_short_name_spool_matches_long_name() {
    use std::os::windows::process::CommandExt;
    // a long name with a space has an 8.3 alias wherever the volume makes them; ask cmd for it (`%~sI`)
    let long_dir = std::env::temp_dir().join(format!("wjgw long name {}", std::process::id()));
    std::fs::create_dir_all(&long_dir).unwrap();
    let o = std::process::Command::new("cmd").raw_arg(format!("/C for %I in (\"{}\") do @echo %~sI", long_dir.display())).output().unwrap();
    let raw = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
    let has_short = raw.file_name().is_some_and(|n| n.to_string_lossy().contains('~'));
    eprintln!("win_short_name_spool: {} -> {} ({} 8.3 alias)", long_dir.display(), raw.display(), if has_short { "an" } else { "no" });
    // on CI the volume makes 8.3 names: a run without one would pass as a plain long-path case, so it fails
    assert!(has_short || std::env::var_os("CI").is_none(), "CI: no 8.3 alias was made for {}", long_dir.display());
    let root = raw.join("gpu-worker");
    std::fs::create_dir_all(&root).unwrap();
    let _w = start(&root, Fault::None, BOTH, Caps::default());
    let long = std::fs::canonicalize(&root).unwrap();
    assert!(client::connect(&root).is_ok(), "the short/raw form is not served");
    assert!(client::connect(&long).is_ok(), "the long form does not reach the same spool");
    drop(_w);
    let _ = std::fs::remove_dir_all(&long_dir);
}

/// A junction whose name has the 8.3 shape, above the spool's last two components, is still a link: refused (the old
/// text compare let `JUNC~1` through). Here, not in `spool_portable.rs`: making the junction runs `cmd`, which the
/// worker source may not name (N1).
#[cfg(windows)]
#[test]
fn win_a_junction_named_like_a_short_name_is_refused() {
    let p = spool("junc");
    let target = p.join("target");
    std::fs::create_dir_all(target.join("windjammer").join("gpu-worker")).unwrap();
    let st = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(p.join("JUNC~1")).arg(&target).output().unwrap();
    assert!(st.status.success(), "mklink /J: {}", String::from_utf8_lossy(&st.stdout));
    assert!(wj_gpu_worker::spool::is_canonical(&target.join("windjammer").join("gpu-worker")).unwrap());
    assert!(!wj_gpu_worker::spool::is_canonical(&p.join("JUNC~1").join("windjammer").join("gpu-worker")).unwrap());
}

/// A junction in the spool's own last two components is still refused, whatever the separators.
#[cfg(windows)]
#[test]
fn win_junction_in_the_root_is_refused_with_mixed_separators() {
    let base = spool("mixjunc");
    let plain = base.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let real = base.join("real");
    std::fs::create_dir_all(real.join("gpu-worker")).unwrap();
    link_dir(&real, &base.join("windjammer"));
    let via = PathBuf::from(format!("{plain}/windjammer\\gpu-worker"));
    let mut dev = FakeDevice::new(BOTH, Fault::None);
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(wj_gpu_worker::worker::serve_with(&via, &mut dev, &Caps::default(), &stop).is_err());
}
