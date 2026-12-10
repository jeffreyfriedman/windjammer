#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! The interpreter's GPU worker route end to end (design `interp-gpu-worker.md` §1 and §4, rung P2): `wj run --gpu
//! force` against a worker serving a temporary spool (on a thread of this test, with the CPU-backed fake device of
//! `wj-gpu-worker`) prints exactly what `--gpu off` prints, for f32 and f64 programs, and every fault (no worker, a
//! wrong lane, a device that goes wrong after the full comparisons, a lost device, a timeout, a width the device did
//! not pass) still gives the CPU's output and says why on a `[gpu]` line. The mutant `gpunoverify` (trust the device)
//! shows the verification is what keeps a wrong lane out.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::{Path, PathBuf};
use std::process::Command;
use wj_gpu_worker::caps::Caps;
use wj_gpu_worker::fake::{FakeDevice, Fault};
use wj_gpu_worker::worker::{Admitted, Handle};

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const BOTH: Admitted = Admitted { f32: true, f64: true };

#[derive(Debug)]
struct Run {
    out: String,
    err: String,
    code: Option<i32>,
}

fn program(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gpu_worker").join(name)
}

/// A fresh, canonical spool path (macOS's temp dir is behind a symlink).
fn spool() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = std::fs::canonicalize(d.path()).unwrap().join("spool");
    (d, p)
}

fn run(p: &Path, gpu: Option<&Path>, arm: Arm) -> Run {
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP", "WJ_JIT_SHADOW_CHECK", "WJ_GPU_DEVICE", "WJ_FOR_MUT_LOWER", "WJ_GPU", "WJ_GPU_SPOOL"] {
        c.env_remove(v);
    }
    arm.apply(&mut c);
    // the outer `while` (20 rounds) stays cold; the inner loops go hot in their first entry and are entered from then on
    c.env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "64").env("WJ_JIT_INLINE_STEP", "1");
    c.args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", "resolved"]);
    match gpu {
        Some(s) => c.args(["--gpu", "force", "--gpu-spool"]).arg(s),
        None => c.args(["--gpu", "off"]),
    };
    let o = c.arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() }
}

fn gpu_lines(r: &Run) -> String {
    r.err.lines().filter(|l| l.starts_with("[gpu]")).collect::<Vec<_>>().join("\n")
}

/// Run `name` without a worker route, then through a worker with `dev` (and `caps`); the outputs must be identical and
/// the route's lines must contain each of `says`.
fn same_output(name: &str, dev: FakeDevice, caps: Caps, says: &[&str]) -> Run {
    same_output_on(name, Box::new(dev), caps, says)
}

fn same_output_on(name: &str, dev: Box<dyn wj_gpu_worker::device::Device + Send>, caps: Caps, says: &[&str]) -> Run {
    let p = program(name);
    let cpu = run(&p, None, Arm::NONE);
    assert_eq!(cpu.code, Some(0), "{name} without the route:\n{}", cpu.err);
    assert!(cpu.out.lines().count() > 100, "{name} prints its lanes");
    let (_d, root) = spool();
    let h = Handle::spawn(&root, dev, caps).unwrap();
    let r = run(&p, Some(&root), Arm::NONE);
    drop(h);
    assert_eq!(r.code, Some(0), "{name} through the worker:\n{}", r.err);
    assert!(r.out == cpu.out, "{name}: the worker route changed the output\n{}", gpu_lines(&r));
    for s in says {
        assert!(r.err.contains(s), "{name}: no `{s}` on stderr:\n{}", gpu_lines(&r));
    }
    r
}

#[test]
fn a_correct_device_runs_the_loops_and_the_output_is_the_cpus() {
    for name in ["saxpy_rep_f32.wj", "saxpy_rep_f64.wj", "stencil_rep_f32.wj"] {
        let r = same_output(name, FakeDevice::new(BOTH, Fault::None), Caps::default(), &["[gpu] worker: device fake-cpu-none", "compared in full with the CPU", "committed"]);
        assert!(!r.err.contains("from now on"), "{name}: a correct device was barred:\n{}", gpu_lines(&r));
    }
}

/// A user with no spool root (no home directory; on Windows the Local AppData known-folder lookup failed) gets the
/// CPU's output and exactly one line saying why, not silence.
#[test]
fn no_spool_root_is_one_line_and_the_cpus_output() {
    let p = program("saxpy_rep_f32.wj");
    let cpu = run(&p, None, Arm::NONE);
    assert_eq!(cpu.code, Some(0), "without the route:\n{}", cpu.err);
    let mut c = Command::new(WJ);
    for v in ["WJ_JIT", "WJ_JIT_LOOP_HOT", "WJ_JIT_DEBUG", "WJ_JIT_INLINE_STEP", "WJ_JIT_SHADOW_CHECK", "WJ_GPU_DEVICE", "WJ_FOR_MUT_LOWER", "WJ_GPU", "WJ_GPU_SPOOL"] {
        c.env_remove(v);
    }
    c.env("WJ_JIT_DEBUG", "1").env("WJ_JIT_LOOP_HOT", "64").env("WJ_JIT_INLINE_STEP", "1");
    c.args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", "resolved", "--gpu", "force", "--gpu-no-default-root"]);
    let o = c.arg(&p).stdin(std::process::Stdio::null()).output().unwrap();
    let r = Run { out: String::from_utf8_lossy(&o.stdout).into(), err: String::from_utf8_lossy(&o.stderr).into(), code: o.status.code() };
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(r.out == cpu.out, "no spool root changed the output");
    let said = r.err.lines().filter(|l| l.starts_with("[gpu] worker: no spool root for this user")).count();
    assert_eq!(said, 1, "want exactly one no-root line:\n{}", gpu_lines(&r));
}

/// Phase P3: the same programs through a hardware adapter (feature `gpu-real`). Without one: `SKIPPED: <reason>`.
#[cfg(feature = "gpu-real")]
#[test]
fn a_real_device_runs_the_loops_and_the_output_is_the_cpus() {
    use wj_gpu_worker::device::Device;
    use wj_gpu_worker::gpu::GpuDevice;
    // the harness's device: hardware, else software (test-only feature `gpu-software-for-tests`, always on in the verify
    // script; the worker itself never takes a software adapter)
    let open = || -> Result<GpuDevice, String> {
        #[cfg(feature = "gpu-software-for-tests")]
        return GpuDevice::open_allowing_software();
        #[cfg(not(feature = "gpu-software-for-tests"))]
        GpuDevice::open()
    };
    let progs = [("saxpy_rep_f32.wj", false), ("stencil_rep_f32.wj", false), ("saxpy_rep_f64.wj", true)];
    for (name, f64) in progs {
        let d = match open() {
            Ok(d) => d,
            Err(e) => {
                assert!(!require_device(), "WJ_GPU_REQUIRE_DEVICE=1 but there is no GPU adapter ({e}): nothing was proved on a device");
                println!("SKIPPED: a_real_device_runs_the_loops: no GPU adapter ({e})");
                return;
            }
        };
        let a = d.admitted();
        let (admitted, probe) = if f64 { (a.f64, d.f64_probe.clone()) } else { (a.f32, Some(d.f32_probe.clone())) };
        if f64 && !a.f64 && !d.info().native_f64 {
            println!("SKIPPED: {name}: the adapter has no native 64-bit floats (f64 stays on the CPU by design)");
            continue;
        }
        if !admitted && d.is_software() {
            // a software adapter that fails the contract probe (llvmpipe gives -0.0 for -0.0 + 0.0, which IEEE 754 makes
            // +0) is refused by design: the loop stays on the CPU, says why, and the output is the CPU's
            let p = probe.expect("a probed width has a report");
            assert!(p.mismatches > 0 && p.errors == 0, "{name}: the probe failed other than by a differing lane:\n{}", d.probe_lines());
            println!("{name}: {}: rejected by the contract probe, the loop stays on the CPU", d.adapter_line());
            same_output_on(name, Box::new(d), Caps::default(), &["did not pass the contract probe"]);
            continue;
        }
        assert!(admitted, "{} not admitted on {}:\n{}", if f64 { "f64" } else { "f32" }, d.key(), d.probe_lines());
        let key = d.key();
        println!("{name}: {}", d.adapter_line());
        let r = same_output_on(name, Box::new(d), Caps::default(), &["compared in full with the CPU", "committed"]);
        assert!(r.err.contains(&format!("[gpu] worker: device {key}")), "{name}: not the real device:\n{}", gpu_lines(&r));
        assert!(!r.err.contains("from now on"), "{name}: the real device was barred:\n{}", gpu_lines(&r));
        println!("{name}: real device {key}: same output as the CPU");
    }
}

/// Is a hardware device required (`WJ_GPU_REQUIRE_DEVICE=1`, set by `verify-gpu-real-device.sh --require-hardware`, not by `--require-gpu`)? A missing
/// adapter is then a failure, never a skip.
#[cfg(feature = "gpu-real")]
fn require_device() -> bool {
    std::env::var_os("WJ_GPU_REQUIRE_DEVICE").is_some_and(|v| v == "1")
}

/// Route-level proof of DEVICE execution (the same on every OS, Windows included): the production adapter choice
/// (`GpuDevice::open`, which never takes a software adapter) serves a worker, `wj run --gpu force` sends its loops
/// there, and the route's own lines show them run on that adapter: the worker line names the adapter's key, loops
/// were compared in full and committed, and nothing fell back to the CPU or was barred. The output is the CPU's.
/// Without a hardware adapter it prints `SKIPPED: ... no hardware GPU adapter`, or, with `WJ_GPU_REQUIRE_DEVICE=1`, fails.
#[cfg(feature = "gpu-real")]
#[test]
fn the_route_executes_on_the_hardware_adapter_and_not_the_cpu() {
    use wj_gpu_worker::device::Device;
    use wj_gpu_worker::gpu::GpuDevice;
    let progs = [("saxpy_rep_f32.wj", false), ("stencil_rep_f32.wj", false), ("saxpy_rep_f64.wj", true)];
    let mut ran = 0;
    for (name, f64) in progs {
        let d = match GpuDevice::open() {
            Ok(d) => d,
            Err(e) => {
                assert!(!require_device(), "WJ_GPU_REQUIRE_DEVICE=1 but there is no hardware GPU adapter ({e}): nothing was proved on a device");
                println!("SKIPPED: the_route_executes_on_the_hardware_adapter: no hardware GPU adapter ({e}); software adapters never serve (not counted as a missing adapter by --require-gpu; --require-hardware fails it)");
                return;
            }
        };
        assert!(!d.is_software(), "open() returned a software adapter: {}", d.adapter_line());
        let a = d.admitted();
        if f64 && !a.f64 {
            assert!(!d.info().native_f64, "{name}: the adapter has native f64 but the probe did not admit it:\n{}", d.probe_lines());
            println!("NOTE: {name}: the adapter has no native 64-bit floats (f64 stays on the CPU by design)");
            continue;
        }
        assert!(a.f32, "f32 not admitted on {}:\n{}", d.key(), d.probe_lines());
        let (key, adapter) = (d.key(), d.adapter_line());
        println!("{adapter}");
        assert!(!key.starts_with("fake"), "the CPU-backed fake device served the route: {key}");
        let r = same_output_on(name, Box::new(d), Caps::default(), &["compared in full with the CPU", "committed"]);
        assert!(r.err.contains(&format!("[gpu] worker: device {key}")), "{name}: the route did not name the adapter {key}:\n{}", gpu_lines(&r));
        for fell_back in ["from now on", "did not pass the contract probe", "the CPU runs every loop", "no worker"] {
            assert!(!r.err.contains(fell_back), "{name}: the route fell back to the CPU (`{fell_back}`):\n{}", gpu_lines(&r));
        }
        println!("{name}: executed on {key}, same output as the CPU");
        ran += 1;
    }
    assert!(ran >= 2, "fewer than two programs ran on the device ({ran})");
}

#[test]
fn a_wrong_lane_is_caught_by_the_full_comparison() {
    same_output("saxpy_rep_f32.wj", FakeDevice::new(BOTH, Fault::CorruptLane(5)), Caps::default(), &["differs from the CPU at lane", "the CPU runs it from now on"]);
}

#[test]
fn a_device_that_goes_wrong_later_is_caught_by_the_sampled_rerun() {
    let r = same_output("saxpy_rep_f64.wj", FakeDevice::new(BOTH, Fault::CorruptAfter(8)), Caps::default(), &["committed", "a re-run lane"]);
    assert!(!r.err.contains("differs from the CPU at lane"), "the full comparisons saw a wrong lane:\n{}", gpu_lines(&r));
}

#[test]
fn flagged_lanes_lost_devices_and_timeouts_give_the_cpu_output() {
    same_output("saxpy_rep_f32.wj", FakeDevice::new(BOTH, Fault::FlagEvery(7)), Caps::default(), &["the device flagged"]);
    same_output("saxpy_rep_f32.wj", FakeDevice::new(BOTH, Fault::LoseDevice), Caps::default(), &["the worker refused it"]);
    let short = Caps { max_job_ms: 20, ..Caps::default() };
    same_output("saxpy_rep_f32.wj", FakeDevice::new(BOTH, Fault::Delay(200)), short, &["the worker refused it"]);
}

#[test]
fn a_width_the_device_did_not_pass_stays_on_the_cpu() {
    same_output("saxpy_rep_f64.wj", FakeDevice::new(Admitted { f32: true, f64: false }, Fault::None), Caps::default(), &["did not pass the contract probe"]);
}

#[test]
fn no_worker_is_one_line_and_the_cpu_output() {
    let p = program("saxpy_rep_f32.wj");
    let cpu = run(&p, None, Arm::NONE);
    let (_d, root) = spool();
    std::fs::create_dir_all(&root).unwrap();
    let r = run(&p, Some(&root), Arm::NONE);
    assert_eq!((r.code, &r.out), (Some(0), &cpu.out), "{}", r.err);
    assert_eq!(r.err.matches("[gpu] worker: no worker listening").count(), 1, "{}", gpu_lines(&r));
    let gone = run(&p, Some(&root.join("missing")), Arm::NONE);
    assert_eq!((gone.code, &gone.out), (Some(0), &cpu.out), "{}", gone.err);
    assert_eq!(gone.err.matches("[gpu] worker: no spool").count(), 1, "{}", gpu_lines(&gone));
}

#[test]
fn without_the_verification_a_wrong_lane_reaches_the_output() {
    let p = program("saxpy_rep_f32.wj");
    let cpu = run(&p, None, Arm::NONE);
    let (_d, root) = spool();
    let _h = Handle::spawn(&root, Box::new(FakeDevice::new(BOTH, Fault::CorruptLane(5))), Caps::default()).unwrap();
    let go = |arm: Arm| run(&p, Some(&root), arm);
    let reach: mutant::Reach<Run> = ("the full comparison catches the wrong lane", &|r: &Run| r.err.contains("differs from the CPU at lane"));
    let wrong = |_: &Run, m: &Run| m.code == Some(0) && m.out != cpu.out;
    if cfg!(debug_assertions) {
        mutant::killed("saxpy_rep_f32.wj", "gpunoverify", &go, reach, &wrong).unwrap();
    }
}

/// A guard that cannot be shown to hold keeps the lanes on the CPU: nothing is launched (the output is the CPU's).
fn guarded(name: &str, says: &[&str]) {
    let r = same_output(name, FakeDevice::new(BOTH, Fault::None), Caps::default(), says);
    assert!(!r.err.contains("ran on the worker"), "{name}: a loop with an unproven guard was launched:\n{}", gpu_lines(&r));
}

#[test]
fn the_lane_guard_keeps_lanes_past_2_pow_24_on_the_cpu() {
    guarded("lane24_f32.wj", &["lane24", "not launched: a lane index is past 2^24"]);
}

#[test]
fn a_guard_the_worker_cannot_show_keeps_the_loop_on_the_cpu() {
    guarded("sqrt_f32.wj", &["sqrt32", "a guard cannot be shown to hold"]);
}

#[test]
fn a_shared_written_vector_is_never_launched() {
    // a closure's capture and a second local reaching the vector are refused
    for name in ["shared_capture_f32.wj", "shared_alias_f32.wj"] {
        guarded(name, &["not launched: a vector's slot is shared"]);
    }
    // a clone is a copy in this interpreter: the launch may go ahead, and the clone must read what it always read
    same_output("shared_clone_f32.wj", FakeDevice::new(BOTH, Fault::None), Caps::default(), &[]);
}

/// A failed transport (here a client timeout: the device answers after the client gave up) turns the route off for
/// the rest of the run, once, and the output is the CPU's.
#[test]
fn a_transport_failure_turns_the_route_off_for_the_run() {
    let r = same_output("saxpy_rep_f32.wj", FakeDevice::new(BOTH, Fault::Delay(7_000)), Caps::default(), &["the worker route failed", "the CPU runs every loop from now on"]);
    assert_eq!(r.err.matches("the worker route failed").count(), 1, "{}", gpu_lines(&r));
    assert!(!r.err.contains("ran on the worker"), "{}", gpu_lines(&r));
}

/// A comparison launch whose CPU side never completes (a unit side-exit) is not counted towards the full
/// comparisons: nothing is committed on the device's word alone. (Debug builds: the mutant drops every comparison.)
#[test]
fn a_launch_that_was_never_compared_does_not_count_towards_the_full_comparisons() {
    if !cfg!(debug_assertions) {
        return;
    }
    let p = program("saxpy_rep_f32.wj");
    let cpu = run(&p, None, Arm::NONE);
    let (_d, root) = spool();
    let _h = Handle::spawn(&root, Box::new(FakeDevice::new(BOTH, Fault::None)), Caps::default()).unwrap();
    let go = |arm: Arm| run(&p, Some(&root), arm);
    let reach: mutant::Reach<Run> = ("the launches are compared in full", &|r: &Run| r.err.contains("compared in full with the CPU"));
    let same = |_: &Run, m: &Run| m.code == Some(0) && m.out == cpu.out && !m.err.contains("committed");
    mutant::spared("saxpy_rep_f32.wj", "gpudropcompare", &go, reach, &same).unwrap();
}
