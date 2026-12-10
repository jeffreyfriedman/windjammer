//! `wj-gpu-worker`: `serve` (the one command a sandbox exemption names; it takes no argument), `status`, `adapters`,
//! `--version`.
//!
//! The worker refuses to start with any `DYLD_*` variable set (its startup closure loads nothing from a writable
//! place, design §3.1), and reads nothing else from the environment. It serves the fixed spool of
//! `client::default_root`. A build without the `wgpu` feature, or a machine without a hardware adapter, serves
//! nothing: `serve` says why and exits 3 (the interpreter then runs every loop on the CPU).

use std::process::ExitCode;

const USAGE: &str = "usage: wj-gpu-worker serve | status | adapters | --version";

fn main() -> ExitCode {
    // before anything else, for every command: a library could be injected into the unsandboxed process
    if dyld_set() {
        eprintln!("wj-gpu-worker: refusing to start with a DYLD_* variable set");
        return ExitCode::from(4);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--version"] => {
            let mut t = String::new();
            if cfg!(feature = "software-adapter-for-tests") {
                t.push_str(" TEST BUILD software-adapter-for-tests");
            }
            if cfg!(feature = "noncompliant-adapter-for-tests") {
                t.push_str(" TEST BUILD noncompliant-adapter-for-tests");
            }
            println!("wj-gpu-worker {} (protocol {}){t}", env!("CARGO_PKG_VERSION"), wj_gpu_worker::proto::VERSION);
            ExitCode::SUCCESS
        }
        ["serve"] => serve(),
        ["status"] => status(),
        // a test build (feature `software-adapter-for-tests`) takes a software adapter when there is no hardware one;
        // every other build refuses software, and there is no flag that changes that
        ["adapters"] => adapters(cfg!(feature = "software-adapter-for-tests")),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Any `DYLD_*` variable set (a library could be injected into the unsandboxed process).
fn dyld_set() -> bool {
    std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("DYLD_"))
}

#[cfg(any(unix, windows))]
fn serve() -> ExitCode {
    let Some(root) = wj_gpu_worker::client::default_root() else {
        eprintln!("wj-gpu-worker: no spool root for this user (no home directory; on Windows, the Local AppData known-folder lookup failed)");
        return ExitCode::from(5);
    };
    serve_at(&root)
}

#[cfg(all(any(unix, windows), feature = "wgpu"))]
fn serve_at(root: &std::path::Path) -> ExitCode {
    use wj_gpu_worker::device::Device;
    let mut dev = match wj_gpu_worker::gpu::GpuDevice::open() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("wj-gpu-worker: no GPU device ({e}); nothing is served at {}", root.display());
            return ExitCode::from(3);
        }
    };
    eprint!("wj-gpu-worker: device {}\n{}", dev.key(), dev.probe_lines());
    let a = dev.admitted();
    if !a.f32 && !a.f64 {
        eprintln!("wj-gpu-worker: the device passed the contract probe at no width; nothing is served");
        return ExitCode::from(3);
    }
    let stop = std::sync::atomic::AtomicBool::new(false);
    match wj_gpu_worker::worker::serve_with(root, &mut dev, &wj_gpu_worker::caps::Caps::default(), &stop) {
        Ok(wj_gpu_worker::worker::Stopped::AlreadyServing) => {
            eprintln!("wj-gpu-worker: another worker serves {}", root.display());
            ExitCode::from(6)
        }
        Ok(s) => {
            eprintln!("wj-gpu-worker: stopped ({s:?})");
            ExitCode::from(if matches!(s, wj_gpu_worker::worker::Stopped::Asked) { 0 } else { 7 })
        }
        Err(e) => {
            eprintln!("wj-gpu-worker: the spool at {} failed: {e}", root.display());
            ExitCode::from(1)
        }
    }
}

#[cfg(all(any(unix, windows), not(feature = "wgpu")))]
fn serve_at(root: &std::path::Path) -> ExitCode {
    eprintln!("wj-gpu-worker: this build has no GPU device backend (build with `--features wgpu`); nothing is served at {}", root.display());
    ExitCode::from(3)
}

/// Every adapter (backend, name, driver, native f64) and the one `serve` would use; then the contract probe on it.
/// With `software` (test builds only: the feature `software-adapter-for-tests`), a software adapter may be picked when there
/// is no hardware one, and the output says so plainly.
#[cfg(feature = "wgpu")]
fn adapters(software: bool) -> ExitCode {
    use wj_gpu_worker::device::Device;
    #[cfg(feature = "noncompliant-adapter-for-tests")]
    println!("NONCOMPLIANT DRIVER (e.g. dzn): validation only");
    let (all, mut pick) = wj_gpu_worker::gpu::adapters();
    #[cfg(feature = "software-adapter-for-tests")]
    if software && pick.is_err() && !all.is_empty() {
        pick = wj_gpu::pick_adapter_allowing_software(&all);
    }
    #[cfg(not(feature = "software-adapter-for-tests"))]
    let _ = (software, &mut pick);
    if all.is_empty() {
        println!("no adapters");
    }
    for (i, a) in all.iter().enumerate() {
        let mark = if pick.as_ref().ok() == Some(&i) { "picked" } else { "-" };
        let f64 = if a.native_f64 { "yes" } else { "no" };
        println!("adapter {i}: backend={} name={:?} driver={:?} type={} native_f64={f64} {mark}", a.backend, a.name, a.driver, a.kind.name());
    }
    match pick {
        Err(e) => {
            println!("picked: none ({e})");
            ExitCode::from(3)
        }
        Ok(_) => match open_device(software) {
            Ok(d) => {
                if d.is_software() {
                    println!("SOFTWARE ADAPTER (lavapipe): correctness only, not a hardware result");
                }
                let a = d.admitted();
                println!("{}", d.adapter_line());
                print!("device {}\n{}admitted: f32={} f64={}\n", d.key(), d.probe_lines(), a.f32, a.f64);
                ExitCode::SUCCESS
            }
            Err(e) => {
                println!("picked adapter failed to open: {e}");
                ExitCode::from(3)
            }
        },
    }
}

#[cfg(feature = "wgpu")]
fn open_device(software: bool) -> Result<wj_gpu_worker::gpu::GpuDevice, String> {
    #[cfg(feature = "software-adapter-for-tests")]
    if software {
        return wj_gpu_worker::gpu::GpuDevice::open_allowing_software();
    }
    let _ = software;
    wj_gpu_worker::gpu::GpuDevice::open()
}

#[cfg(not(feature = "wgpu"))]
fn adapters(_software: bool) -> ExitCode {
    println!("this build has no GPU device backend (build with `--features wgpu`)");
    ExitCode::from(3)
}

#[cfg(any(unix, windows))]
fn status() -> ExitCode {
    let Some(root) = wj_gpu_worker::client::default_root() else { return ExitCode::from(5) };
    let dir = match wj_gpu_worker::spool::open_dir(&root) {
        Ok(d) => d,
        Err(_) => {
            println!("no spool at {}", root.display());
            return ExitCode::from(1);
        }
    };
    if !wj_gpu_worker::spool::alive(&dir, wj_gpu_worker::worker::BELL) {
        println!("no worker listening at {}", root.display());
        return ExitCode::from(1);
    }
    // through the directory descriptor, never following a link
    match wj_gpu_worker::spool::read_small(&dir, wj_gpu_worker::worker::STATUS, 4096).map(|b| String::from_utf8_lossy(&b).into_owned()) {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::from(1),
    }
}

#[cfg(not(any(unix, windows)))]
fn serve() -> ExitCode {
    eprintln!("wj-gpu-worker: this platform has no spool transport");
    ExitCode::from(3)
}

#[cfg(not(any(unix, windows)))]
fn status() -> ExitCode {
    ExitCode::from(1)
}
