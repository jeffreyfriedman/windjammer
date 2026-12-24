//! `wj-gpu-worker`: `serve` (the one command a sandbox exemption names; it takes no argument), `status`, `--version`.
//!
//! The worker refuses to start with any `DYLD_*` variable set (its startup closure loads nothing from a writable
//! place, design §3.1), and reads nothing else from the environment. It serves the fixed spool of
//! `client::default_root`. A build without a device backend serves nothing: `serve` says so and exits 3.

use std::process::ExitCode;

const USAGE: &str = "usage: wj-gpu-worker serve | status | --version";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--version"] => {
            println!("wj-gpu-worker {} (protocol {})", env!("CARGO_PKG_VERSION"), wj_gpu_worker::proto::VERSION);
            ExitCode::SUCCESS
        }
        ["serve"] => serve(),
        ["status"] => status(),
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

#[cfg(unix)]
fn serve() -> ExitCode {
    if dyld_set() {
        eprintln!("wj-gpu-worker: refusing to start with a DYLD_* variable set");
        return ExitCode::from(4);
    }
    let Some(root) = wj_gpu_worker::client::default_root() else {
        eprintln!("wj-gpu-worker: no home directory for this user");
        return ExitCode::from(5);
    };
    // the real device (wj_gpu) arrives with design phase P3; until then this build has none
    eprintln!("wj-gpu-worker: this build has no GPU device backend; nothing is served at {}", root.display());
    ExitCode::from(3)
}

#[cfg(unix)]
fn status() -> ExitCode {
    let Some(root) = wj_gpu_worker::client::default_root() else { return ExitCode::from(5) };
    let dir = match wj_gpu_worker::spool::open_dir(&root) {
        Ok(d) => d,
        Err(e) => {
            println!("no spool at {}: {e}", root.display());
            return ExitCode::from(1);
        }
    };
    if wj_gpu_worker::spool::alive(&dir, wj_gpu_worker::worker::BELL) != wj_gpu_worker::spool::Bell::Listening {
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

#[cfg(not(unix))]
fn serve() -> ExitCode {
    if dyld_set() {
        return ExitCode::from(4);
    }
    eprintln!("wj-gpu-worker: the spool transport is unix-only in this version");
    ExitCode::from(3)
}

#[cfg(not(unix))]
fn status() -> ExitCode {
    ExitCode::from(1)
}
