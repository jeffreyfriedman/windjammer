use anyhow::Result;
use colored::Colorize;
use std::path::{Path, PathBuf};

pub fn execute(all: bool, sidecars: bool, tmp: bool, generated: bool, older_than_hours: u64, yes: bool, wait: bool) -> Result<()> {
    if generated {
        return super::clean_generated::run(&std::env::current_dir()?, yes);
    }
    if tmp {
        return super::tmp_janitor::run(older_than_hours, yes);
    }
    if sidecars {
        remove_sidecars(&std::env::current_dir()?);
        return Ok(());
    }
    if all {
        // `--all` deletes the shared target trees: never under a running build
        crate::cargo_cache::require_trees_free(wait).map_err(|e| anyhow::anyhow!(e))?;
    }
    crate::nprintln!("{}", "Cleaning Windjammer build artifacts...".cyan().bold());
    crate::nprintln!();

    let mut total_freed = 0u64;

    total_freed += clean_temp_artifacts()?;

    // Always soft-prune the shared cache when disk is low.
    let prune_report = crate::cargo_cache::reclaim();
    total_freed += prune_report.freed_bytes;
    for p in &prune_report.removed_paths {
        crate::nprintln!("  {} pruned {}", "cleaned".green(), p.display());
    }

    if all {
        total_freed += clean_local_target()?;
        total_freed += clean_shared_cache_prompt()?;
    }

    crate::nprintln!();
    if total_freed > 0 {
        crate::nprintln!(
            "  {} Freed approximately {}",
            "done".green().bold(),
            format_size(total_freed)
        );
    } else {
        crate::nprintln!("  {} Nothing to clean", "ok".green());
    }

    Ok(())
}

/// `wj clean --sidecars`: delete legacy `*.wj.meta` files next to sources under `root`.
fn remove_sidecars(root: &Path) {
    let removed = crate::metadata::legacy_sidecars::remove(root);
    for p in &removed {
        crate::nprintln!("  {} {}", "removed".green(), p.display());
    }
    crate::nprintln!(
        "  {} {} legacy sidecar(s) removed",
        "done".green().bold(),
        removed.len()
    );
}

/// Temp dirs younger than this are left alone (another process may be using them).
const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

fn is_stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > STALE_AFTER)
}

fn clean_temp_artifacts() -> Result<u64> {
    let mut freed = 0u64;
    let temp = std::env::temp_dir();

    let windjammer_test = temp.join("windjammer-test");
    if windjammer_test.exists() && is_stale(&windjammer_test) {
        let size = dir_size(&windjammer_test);
        std::fs::remove_dir_all(&windjammer_test)?;
        crate::nprintln!(
            "  {} removed {} ({})",
            "cleaned".green(),
            windjammer_test.display(),
            format_size(size)
        );
        freed += size;
    }

    let stale_prefixes = ["wj_", "wj-", "windjammer_", "windjammer-"];
    if let Ok(entries) = std::fs::read_dir(&temp) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            // Only stale dirs: a recently touched one may belong to a build or test that is running now.
            if stale_prefixes.iter().any(|p| name_str.starts_with(p)) && entry.path().is_dir() && is_stale(&entry.path()) {
                let size = dir_size(&entry.path());
                if let Err(e) = std::fs::remove_dir_all(entry.path()) {
                    crate::neprintln!(
                        "  {} failed to remove {}: {}",
                        "warning".yellow(),
                        entry.path().display(),
                        e
                    );
                } else {
                    crate::nprintln!(
                        "  {} removed {} ({})",
                        "cleaned".green(),
                        entry.path().display(),
                        format_size(size)
                    );
                    freed += size;
                }
            }
        }
    }

    Ok(freed)
}

fn clean_local_target() -> Result<u64> {
    let mut freed = 0u64;

    let cwd = std::env::current_dir()?;
    let target = cwd.join("target");
    if target.exists() {
        let size = dir_size(&target);
        crate::nprintln!(
            "  {} removing {} ({})",
            "cleaning".yellow(),
            target.display(),
            format_size(size)
        );
        std::fs::remove_dir_all(&target)?;
        freed += size;
    }

    let nested_targets = find_nested_targets(&cwd, 3);
    for nested in nested_targets {
        if nested == target {
            continue;
        }
        let size = dir_size(&nested);
        if size > 0 {
            crate::nprintln!(
                "  {} removing {} ({})",
                "cleaning".yellow(),
                nested.display(),
                format_size(size)
            );
            std::fs::remove_dir_all(&nested)?;
            freed += size;
        }
    }

    Ok(freed)
}

fn clean_shared_cache_prompt() -> Result<u64> {
    // Non-interactive deep clean of shared+verify trees (user passed --all).
    let shared = crate::cargo_cache::shared_target_dir();
    let verify = crate::cargo_cache::verify_target_dir();
    let mut freed = 0u64;
    for dir in [shared, verify] {
        if dir.exists() {
            let size = dir_size(&dir);
            crate::nprintln!(
                "  {} removing shared cache {} ({})",
                "cleaning".yellow(),
                dir.display(),
                format_size(size)
            );
            std::fs::remove_dir_all(&dir)?;
            freed += size;
        }
    }
    Ok(freed)
}

fn find_nested_targets(dir: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut results = Vec::new();
    find_nested_targets_recursive(dir, max_depth, 0, &mut results);
    results
}

fn find_nested_targets_recursive(
    dir: &Path,
    max_depth: usize,
    current_depth: usize,
    results: &mut Vec<PathBuf>,
) {
    if current_depth > max_depth {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        if name_str == "target" && path.join("release").exists() || path.join("debug").exists() {
            results.push(path);
        } else if name_str != "node_modules" && !name_str.starts_with('.') {
            find_nested_targets_recursive(&path, max_depth, current_depth + 1, results);
        }
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total += dir_size(&p);
            } else if let Ok(meta) = p.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} bytes", bytes)
    }
}
