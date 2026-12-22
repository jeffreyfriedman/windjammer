//! `wj cache` — shared Cargo target status, prune, and setup.

use crate::cargo_cache::{
    self, format_size, prune, write_setup_scripts, PruneOptions, TargetKind,
    DEFAULT_INCREMENTAL_MAX_AGE_DAYS, DEFAULT_MIN_FREE_GIB,
};
use anyhow::Result;
use colored::*;

pub fn execute_path(verify: bool) -> Result<()> {
    let kind = if verify {
        TargetKind::Verify
    } else {
        TargetKind::Shared
    };
    let dir = cargo_cache::target_dir(kind);
    crate::nprintln!("{}", dir.display());
    Ok(())
}

pub fn execute_status() -> Result<()> {
    let s = cargo_cache::status();
    crate::nprintln!("{}", "Windjammer Cargo cache".cyan().bold());
    crate::nprintln!("  root:    {}", s.root.display());
    crate::nprintln!(
        "  shared:  {} ({})",
        s.shared.display(),
        format_size(s.shared_bytes)
    );
    crate::nprintln!(
        "  verify:  {} ({})",
        s.verify.display(),
        format_size(s.verify_bytes)
    );
    match s.free_bytes {
        Some(b) => crate::nprintln!("  free:    {} on volume", format_size(b)),
        None => crate::nprintln!("  free:    (unknown)"),
    }
    if s.using_local_fallback {
        crate::nprintln!(
            "  {}",
            "note: using local ./target fallback (set WJ_CARGO_TARGET_ROOT or fix permissions)"
                .yellow()
        );
    }
    crate::nprintln!();
    crate::nprintln!(
        "  Low-disk prune threshold: {} GiB (override with WJ_DISK_FREE_MIN_GIB)",
        DEFAULT_MIN_FREE_GIB
    );
    crate::nprintln!(
        "  Incremental max age: {} days",
        DEFAULT_INCREMENTAL_MAX_AGE_DAYS
    );
    Ok(())
}

pub fn execute_prune(aggressive: bool, force: bool, wait: bool) -> Result<()> {
    if force {
        // `--force` deletes what a build holds: refuse (or wait) while a running build holds the shared cache
        crate::cargo_cache::require_trees_free(wait).map_err(|e| anyhow::anyhow!(e))?;
    }
    // Soft reclaim before reporting so long agent sessions stay under the threshold.
    let report = prune(PruneOptions {
        aggressive,
        auto_low_disk: true,
        force,
        ..PruneOptions::default()
    });

    if report.low_disk {
        crate::nprintln!(
            "{}",
            "Low free disk — applied aggressive incremental prune."
                .yellow()
                .bold()
        );
    }

    if report.freed_bytes == 0 && report.removed_paths.is_empty() {
        crate::nprintln!("{} Nothing to prune", "ok".green());
        // what was left alone, and why (a running build, files written within the hour)
        for msg in &report.messages {
            crate::nprintln!("  {}", msg);
        }
    } else {
        crate::nprintln!(
            "{} Freed approximately {}",
            "done".green().bold(),
            format_size(report.freed_bytes)
        );
        for msg in &report.messages {
            crate::nprintln!("  {}", msg);
        }
        if report.removed_paths.len() <= 20 {
            for p in &report.removed_paths {
                crate::nprintln!("  removed {}", p.display());
            }
        } else {
            crate::nprintln!("  removed {} paths", report.removed_paths.len());
        }
    }
    Ok(())
}

pub fn execute_setup() -> Result<()> {
    let (sh, ps1) = write_setup_scripts()?;
    crate::nprintln!("{}", "Wrote shell helpers:".cyan().bold());
    crate::nprintln!("  {}", sh.display());
    crate::nprintln!("  {}", ps1.display());
    crate::nprintln!();
    crate::nprintln!("macOS / Linux — add to your shell profile:");
    crate::nprintln!("  source {}", sh.display());
    crate::nprintln!();
    crate::nprintln!("Windows PowerShell — add to your profile:");
    crate::nprintln!("  . '{}'", ps1.display());
    crate::nprintln!();
    crate::nprintln!(
        "wj / wj-game set CARGO_TARGET_DIR automatically; sourcing is for bare `cargo` invocations."
    );
    crate::nprintln!("Opt out: WJ_USE_LOCAL_TARGET=1");
    Ok(())
}

/// `wj cache warm`: compile a trivial program once so the shared target tree holds the pre-built
/// runtime. Later `wj build` / `wj run --compiled` of programs without network, async, CLI or crypto code
/// then take about a second of CPU instead of compiling the runtime's dependencies on first use.
pub fn execute_warm() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("warm.wj");
    std::fs::write(&src, "fn main() {\n    println(\"warm\")\n}\n")?;
    let out = dir.path().join("out");
    let exe = std::env::current_exe()?;
    let status = std::process::Command::new(exe)
        .arg("build")
        .arg(&src)
        .arg("-o")
        .arg(&out)
        .status()?;
    anyhow::ensure!(status.success(), "warm-up build failed");
    let s = cargo_cache::status();
    crate::nprintln!(
        "{} runtime cache ready ({} in {})",
        "Warm:".green().bold(),
        format_size(s.shared_bytes),
        s.shared.display()
    );
    Ok(())
}
