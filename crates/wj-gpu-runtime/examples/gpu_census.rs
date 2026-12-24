//! OF0 feature census printer. For every adapter the wgpu instance offers, prints at line start
//!   GPU-CENSUS-ADAPTER: <name> | <backend> | <device type>
//! then that adapter's census as one JSON document on one line, and ends with `GPU-CENSUS-DONE: <n> adapter(s)`.
//! Hardware and software adapters (lavapipe, WARP) are reported alike, each as itself; the job gate decides which it
//! accepts. `WGPU_BACKEND` (and, on Vulkan, `VK_ICD_FILENAMES`) narrows what the instance sees.
//!
//!   cargo run --release -p wj_gpu --example gpu_census -- [--out DIR] [--no-probe] [--open-repeats N]
//!
//! `--out DIR` also writes each document, pretty-printed, to `DIR/<index>-<backend>-<name>.json`.
//! Exit status: 0 when at least one adapter was reported and every printed feature list reads back equal to
//! `adapter.features()`; 1 otherwise (no adapter, or a printed list that disagrees with the adapter).
//! The census code is `tests/census/mod.rs`; its checks are `tests/gpu_census.rs`.

#[path = "../tests/census/mod.rs"]
mod census;

use std::process::ExitCode;

fn slug(text: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').to_string()
}

fn main() -> ExitCode {
    let mut out_dir: Option<std::path::PathBuf> = None;
    let mut opts = census::Options::FULL;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out_dir = args.next().map(Into::into),
            "--no-probe" => opts.probe_cooperative_matrix = false,
            "--open-repeats" => {
                opts.open_repeats = match args.next().and_then(|v| v.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("--open-repeats needs a number");
                        return ExitCode::from(2);
                    }
                }
            }
            other => {
                eprintln!("unknown argument {} (use --out DIR, --no-probe, --open-repeats N)", other);
                return ExitCode::from(2);
            }
        }
    }
    if let Some(dir) = &out_dir {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("cannot create {}: {}", dir.display(), e);
            return ExitCode::from(2);
        }
    }
    let instance = census::instance();
    let found = census::adapters(&instance);
    let mut failed = false;
    for (i, item) in found.iter().enumerate() {
        let info = item.adapter.get_info();
        println!("{}", census::adapter_line(&info));
        let doc = census::census(item, i, opts);
        let line = doc.render(None);
        println!("{}", line);
        // The anti-hard-coding check, on the printed text of this very run.
        match census::printed_features(&line) {
            Ok(printed) if printed == item.adapter.features() => {}
            Ok(printed) => {
                eprintln!(
                    "GPU-CENSUS-MISMATCH: adapter {} printed {:?} but reports {:?}",
                    i,
                    printed,
                    item.adapter.features()
                );
                failed = true;
            }
            Err(e) => {
                eprintln!("GPU-CENSUS-MISMATCH: adapter {}: printed document unreadable: {}", i, e);
                failed = true;
            }
        }
        if let Some(dir) = &out_dir {
            let name = format!("{}-{:?}-{}.json", i, info.backend, slug(&info.name)).to_lowercase();
            let path = dir.join(name);
            if let Err(e) = std::fs::write(&path, doc.render(Some(2)) + "\n") {
                eprintln!("cannot write {}: {}", path.display(), e);
                failed = true;
            }
        }
    }
    println!("GPU-CENSUS-DONE: {} adapter(s)", found.len());
    if found.is_empty() {
        eprintln!("GPU-CENSUS: no adapter found (WGPU_BACKEND, VK_ICD_FILENAMES, or a sandbox hiding the GPU?)");
        return ExitCode::FAILURE;
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
