//! Build cache helpers: incremental-safe writes, stale Cargo.toml cleanup,
//! compiler-version tracking, and source-level incremental compilation support.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Write file only if content has changed, preserving mtime for Cargo's
/// incremental compilation when the generated Rust is identical.
pub fn write_if_changed(path: &Path, content: &str) -> std::io::Result<bool> {
    if path.exists() {
        if let Ok(existing) = std::fs::read_to_string(path) {
            if existing == content {
                return Ok(false);
            }
        }
    }
    std::fs::write(path, content)?;
    Ok(true)
}

/// Check if a generated .rs file is still fresh relative to its .wj source.
/// Returns true if the output exists and is newer than (or same age as) the source.
///
/// NOTE: Mtime alone is NOT sufficient for codegen skip decisions — use
/// [`is_codegen_cache_valid`] which also validates source content fingerprints.
pub fn is_output_fresh(source: &Path, output: &Path) -> bool {
    let source_mtime = match std::fs::metadata(source).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let output_mtime = match std::fs::metadata(output).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    output_mtime >= source_mtime
}

/// Authoritative check for whether generated Rust can be skipped.
///
/// Requires ALL of:
/// - Output `.rs` exists
/// - Output mtime >= source mtime (sanity)
/// - `.wj.meta` fingerprint matches current source content + compiler identity
///
/// This prevents silent stale-output bugs where `.rs` mtime is newer than `.wj`
/// but content is outdated (e.g. manual touch, wrong copy, partial build).
///
/// `cache_root` is the shared cache root (`CompilerConfig::cache_root`): manifest-less trees keep their `.wj.meta`
/// entries under it. Every function below that reads or clears `.wj.meta` entries takes it the same way.
pub fn is_codegen_cache_valid(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
) -> bool {
    crate::compiler::incremental::is_codegen_cache_valid(
        source,
        source_path,
        output_path,
        cache_root,
        dep_roots,
    )
}

fn is_mod_wj_source(source_path: &Path) -> bool {
    source_path.file_name().and_then(|n| n.to_str()) == Some("mod.wj")
}

fn is_lib_wj_source(source_path: &Path) -> bool {
    source_path.file_name().and_then(|n| n.to_str()) == Some("lib.wj")
}

fn is_mod_items_output(output_path: &Path) -> bool {
    output_path.file_name().and_then(|n| n.to_str()) == Some("_mod_items.rs")
}

fn is_lib_items_output(output_path: &Path) -> bool {
    output_path.file_name().and_then(|n| n.to_str()) == Some("_lib_items.rs")
}

/// Path to the module-system `mod.rs` that absorbs merged `mod.wj` output.
fn merged_mod_rs_for_mod_wj(
    source_path: &Path,
    src_base: &Path,
    output_dir: &Path,
) -> Option<PathBuf> {
    let relative = source_path.strip_prefix(src_base).ok()?;
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    let mut mod_rs = output_dir.to_path_buf();
    if !parent.as_os_str().is_empty() {
        mod_rs.push(parent);
    }
    mod_rs.push("mod.rs");
    if mod_rs.exists() {
        return Some(mod_rs);
    }
    // Library builds at crate root emit lib.rs instead of mod.rs
    let lib_rs = output_dir.join("lib.rs");
    if parent.as_os_str().is_empty() && lib_rs.exists() {
        return Some(lib_rs);
    }
    Some(mod_rs)
}

/// Crate-root `lib.wj` merges into `lib.rs` after module generation.
fn merged_lib_rs_for_lib_wj(output_dir: &Path) -> Option<PathBuf> {
    let lib_rs = output_dir.join("lib.rs");
    if lib_rs.exists() {
        Some(lib_rs)
    } else {
        None
    }
}

fn library_merged_output_valid(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    src_base: &Path,
    output_dir: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
    dep_epoch: Option<u64>,
) -> bool {
    let fingerprint_ok = if let Some(epoch) = dep_epoch {
        crate::compiler::incremental::fingerprint_matches_cached_with_dep_epoch(
            source,
            source_path,
            cache_root,
            epoch,
        )
    } else {
        crate::compiler::incremental::fingerprint_matches_cached(source, source_path, cache_root, dep_roots)
    };
    if !fingerprint_ok {
        return false;
    }
    if is_mod_wj_source(source_path) && is_mod_items_output(output_path) && !output_path.exists() {
        if let Some(mod_rs) = merged_mod_rs_for_mod_wj(source_path, src_base, output_dir) {
            return mod_rs.exists() && is_output_fresh(source_path, &mod_rs);
        }
        return false;
    }
    if is_lib_wj_source(source_path) && is_lib_items_output(output_path) && !output_path.exists() {
        if let Some(lib_rs) = merged_lib_rs_for_lib_wj(output_dir) {
            return lib_rs.exists() && is_output_fresh(source_path, &lib_rs);
        }
        return false;
    }
    false
}

/// Library `mod.wj` codegen writes `_mod_items.rs`, then `generate_mod_file` merges it
/// into `mod.rs` and deletes `_mod_items.rs`. Stale detection must accept that path.
pub fn is_library_codegen_cache_valid(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    src_base: &Path,
    output_dir: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
) -> bool {
    if (is_mod_wj_source(source_path) && is_mod_items_output(output_path)
        || is_lib_wj_source(source_path) && is_lib_items_output(output_path))
        && !output_path.exists()
    {
        return library_merged_output_valid(
            source,
            source_path,
            output_path,
            src_base,
            output_dir,
            cache_root,
            dep_roots,
            None,
        );
    }
    is_codegen_cache_valid(source, source_path, output_path, cache_root, dep_roots)
}

pub fn is_library_codegen_cache_valid_with_dep_epoch(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    src_base: &Path,
    output_dir: &Path,
    cache_root: &Path,
    dep_epoch: u64,
) -> bool {
    if (is_mod_wj_source(source_path) && is_mod_items_output(output_path)
        || is_lib_wj_source(source_path) && is_lib_items_output(output_path))
        && !output_path.exists()
    {
        return library_merged_output_valid(
            source,
            source_path,
            output_path,
            src_base,
            output_dir,
            cache_root,
            &[],
            Some(dep_epoch),
        );
    }
    crate::compiler::incremental::is_codegen_cache_valid_with_dep_epoch(
        source,
        source_path,
        output_path,
        cache_root,
        dep_epoch,
    )
}

/// Compute the set of .wj files that need recompilation.
/// A file is "dirty" if its output is missing or fails [`is_codegen_cache_valid`].
/// When the compiler binary itself has changed, ALL files are marked dirty.
/// Returns (dirty_files, skipped_count).
pub fn compute_dirty_files(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
) -> (Vec<usize>, usize) {
    let dep_epoch = crate::compiler::incremental::dep_metadata_epoch(dep_roots);
    compute_dirty_files_with_dep_epoch(wj_files, src_base, output, cache_root, dep_roots, dep_epoch)
}

/// Like [`compute_dirty_files`] but pins dep-metadata epoch for the whole build.
pub fn compute_dirty_files_with_dep_epoch(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    _dep_roots: &[PathBuf],
    dep_epoch: u64,
) -> (Vec<usize>, usize) {
    let compiler_changed = !is_compiler_stamp_fresh(output);
    if compiler_changed {
        return ((0..wj_files.len()).collect(), 0);
    }

    let mut dirty_indices = Vec::new();
    let mut skipped = 0;

    for (i, (file, source)) in wj_files.iter().enumerate() {
        let output_file =
            match crate::project_paths::resolve_wj_output_path_library(src_base, file, output) {
                Ok(p) => p,
                Err(_) => {
                    dirty_indices.push(i);
                    continue;
                }
            };

        // Match post-build stale detection: re-read from disk and use dep epoch snapshot.
        let source = std::fs::read_to_string(file).unwrap_or_else(|_| source.clone());
        if is_library_codegen_cache_valid_with_dep_epoch(
            &source,
            file,
            &output_file,
            src_base,
            output,
            cache_root,
            dep_epoch,
        ) {
            skipped += 1;
        } else {
            dirty_indices.push(i);
        }
    }

    (dirty_indices, skipped)
}

/// Files whose Rust must be re-emitted: the stale ones plus every transitive dependent of a
/// stale file (`reanalysis_set`). A file's output embeds call sites generated against its
/// dependencies' inferred signatures (borrow vs own, widths), so unchanged source bytes do
/// not make it up to date once a dependency's signatures may have moved.
pub fn compute_codegen_files(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    dep_epoch: u64,
    reanalysis_set: &std::collections::HashSet<usize>,
) -> (Vec<usize>, usize) {
    let (mut dirty, _) =
        compute_dirty_files_with_dep_epoch(wj_files, src_base, output, cache_root, &[], dep_epoch);
    dirty.extend(reanalysis_set.iter().copied());
    dirty.sort_unstable();
    dirty.dedup();
    let skipped = wj_files.len().saturating_sub(dirty.len());
    (dirty, skipped)
}

pub fn is_compiler_stamp_fresh(output: &Path) -> bool {
    crate::compiler::incremental::is_compiler_stamp_fresh(output)
}

/// Write (or refresh) the compiler stamp in the output directory.
pub fn write_compiler_stamp(output: &Path) -> std::io::Result<()> {
    crate::compiler::incremental::write_compiler_stamp(output)
}

/// Close a build of `output`: stamp it when it succeeded. With lint errors pending the build did not succeed, so the
/// stamp is removed and the next build clears the analysis cache: every file is linted again (a failed lint is never
/// cached as success).
pub fn finish_build_stamp(output: &Path, succeeded: bool) {
    if succeeded {
        let _ = write_compiler_stamp(output);
    } else {
        crate::compiler::incremental::remove_compiler_stamp(output);
    }
}

/// When the compiler binary changed since the last build, drop stale analysis meta so
/// fingerprint checks cannot falsely treat old generated Rust as fresh.
pub fn invalidate_meta_cache_on_compiler_change(src_base: &Path, cache_root: &Path, output: &Path) -> bool {
    if crate::compiler::incremental::is_compiler_stamp_fresh(output) {
        return false;
    }
    let meta_root = crate::metadata::meta_cache_root(src_base, cache_root);
    if meta_root.exists() {
        // `rust-surfaces/` is not analysis output: this build wrote it (generated surfaces, own-Rust-half metadata)
        // before this point, and the call sites compile against it.
        for entry in std::fs::read_dir(&meta_root).into_iter().flatten().flatten() {
            if entry.file_name() == "rust-surfaces" {
                continue;
            }
            let p = entry.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
        crate::neprintln!(
            "⟳ Compiler changed — cleared analysis cache at {}",
            meta_root.display()
        );
    }
    // a manifest-less program keeps one entry per module file
    for entry in crate::metadata::peer_meta_entries(src_base, cache_root) {
        let _ = std::fs::remove_file(entry);
    }
    true
}

/// Check if ALL source files are fresh (whole-crate fast path).
/// Also checks dependency metadata freshness relative to the newest source mtime
/// and whether the compiler binary itself has changed since the last build.
pub fn all_sources_fresh(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    dep_metadata_paths: &[PathBuf],
) -> bool {
    if !is_compiler_stamp_fresh(output) {
        return false;
    }

    let mut max_dep_mtime = SystemTime::UNIX_EPOCH;
    for dep_path in dep_metadata_paths {
        if let Ok(meta) = std::fs::metadata(dep_path) {
            if let Ok(mtime) = meta.modified() {
                if mtime > max_dep_mtime {
                    max_dep_mtime = mtime;
                }
            }
        }
    }

    for (file, source) in wj_files {
        let output_file =
            match crate::project_paths::resolve_wj_output_path_library(src_base, file, output) {
                Ok(p) => p,
                Err(_) => return false,
            };

        if !is_library_codegen_cache_valid(
            source,
            file,
            &output_file,
            src_base,
            output,
            cache_root,
            dep_metadata_paths,
        ) {
            return false;
        }

        // If any dep metadata is newer than the output, the output is stale
        // (cross-crate ownership may have changed)
        if let Ok(out_meta) = std::fs::metadata(&output_file) {
            if let Ok(out_mtime) = out_meta.modified() {
                if max_dep_mtime > out_mtime {
                    return false;
                }
            }
        }
    }

    true
}

/// True when `source_path` belongs to the library crate under transpilation (not an
/// injected stdlib or other out-of-tree analysis source).
pub fn is_library_source_under_root(source_path: &Path, src_base: &Path) -> bool {
    source_path.strip_prefix(src_base).is_ok()
}

/// After a library build (or whole-crate skip), verify every `.wj` file has a
/// codegen output that passes [`is_codegen_cache_valid`].
///
/// Fails loudly instead of leaving stale `.rs` files that compile but run wrong code.
///
/// Out-of-tree sources (e.g. compiler stdlib injects for `use std::collections`) are
/// analysis-only and must not be validated against the user crate output directory.
pub fn find_stale_codegen_outputs(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
) -> Vec<PathBuf> {
    find_stale_codegen_outputs_with_dep_epoch(wj_files, src_base, output, cache_root, dep_roots, None)
}

/// Like [`find_stale_codegen_outputs`] but optionally pins dep-metadata epoch from build start.
pub fn find_stale_codegen_outputs_with_dep_epoch(
    wj_files: &[(PathBuf, String)],
    src_base: &Path,
    output: &Path,
    cache_root: &Path,
    dep_roots: &[PathBuf],
    dep_epoch: Option<u64>,
) -> Vec<PathBuf> {
    let mut stale = Vec::new();
    for (file, source) in wj_files {
        if !is_library_source_under_root(file, src_base) {
            continue;
        }
        // Re-read from disk so fingerprint validation matches what was written at codegen time.
        let source = std::fs::read_to_string(file).unwrap_or(source.clone());
        let output_file =
            match crate::project_paths::resolve_wj_output_path_library(src_base, file, output) {
                Ok(p) => p,
                Err(_) => {
                    stale.push(file.clone());
                    continue;
                }
            };
        let cache_valid = if let Some(epoch) = dep_epoch {
            is_library_codegen_cache_valid_with_dep_epoch(
                &source,
                file,
                &output_file,
                src_base,
                output,
                cache_root,
                epoch,
            )
        } else {
            is_library_codegen_cache_valid(&source, file, &output_file, src_base, output, cache_root, dep_roots)
        };
        if !cache_valid {
            stale.push(file.clone());
        }
    }
    stale
}

/// Remove any Cargo.toml files nested under the output root.
/// Older compiler versions generated per-directory manifests; these confuse Cargo
/// into treating subdirectories as separate packages, causing cyclic dependency errors.
pub(crate) fn clean_nested_cargo_toml(output_dir: &Path) {
    fn visit(dir: &Path, root: &Path) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().and_then(|n| n.to_str()) == Some("target") {
                    continue;
                }
                visit(&path, root);
            } else if path.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml")
                && path.parent() != Some(root)
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    visit(output_dir, output_dir);
}
