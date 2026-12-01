//! Content + compiler fingerprints for incremental cache validation.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::SystemTime;

/// Fingerprint of a source file for analysis cache validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFingerprint {
    pub content_hash: u64,
    pub compiler_version: String,
    pub dep_metadata_epoch: u64,
    /// Hash of generated `.rs` content at emit time; catches stale outputs when
    /// source fingerprint matches but on-disk Rust diverges.
    pub output_hash: u64,
}

pub fn hash_source(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

pub fn hash_output(output: &str) -> u64 {
    hash_source(output)
}

/// Identity of this compiler build for stamps and `.wj.meta` fingerprints: [`crate::compiler_config::compiler_key`]
/// (content of all build inputs, baked in at build time). A copy of the binary is the same compiler; a rebuild from
/// different inputs is not.
pub fn compiler_build_identity() -> String {
    crate::compiler_config::compiler_key().unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// Check whether `.wj-compiler-stamp` in `output` matches this compiler binary.
pub fn is_compiler_stamp_fresh(output: &Path) -> bool {
    is_compiler_stamp_fresh_for(output, lints_warn_only())
}

/// [`is_compiler_stamp_fresh`] for a build whose lint mode is stated by the caller (`wj run` builds dependencies
/// with lint errors as warnings in a child process; the check runs in the parent).
pub fn is_compiler_stamp_fresh_for(output: &Path, warn_build: bool) -> bool {
    const COMPILER_STAMP_FILE: &str = ".wj-compiler-stamp";
    let stamp_path = output.join(COMPILER_STAMP_FILE);
    let stamp_mtime = match std::fs::metadata(&stamp_path).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(meta) = std::fs::metadata(&exe) {
            if let Ok(compiler_mtime) = meta.modified() {
                if compiler_mtime > stamp_mtime {
                    return false;
                }
            }
        }
    }
    match std::fs::read_to_string(&stamp_path) {
        Ok(content) => stamp_admits(content.trim(), &compiler_build_identity(), warn_build),
        Err(_) => false,
    }
}

/// Marker the stamp carries when the output was generated with error-level lints downgraded to warnings
/// (`wj run`'s dependency builds, `RUN_LINTS_WARN`).
const LINTS_WARN_MARK: &str = " lints=warn";

fn lints_warn_only() -> bool {
    crate::compiler_config::env_flag(crate::linter::rust_leakage::RUN_LINTS_WARN)
}

/// Does a stamp's text admit the output for a build in the given lint mode? The lint mode is an input of the
/// output: a strict build passed every lint, so it serves both modes; a warn build may hold lint errors and serves
/// only warn builds.
fn stamp_admits(stamp: &str, identity: &str, warn_build: bool) -> bool {
    stamp == identity || (warn_build && stamp == format!("{identity}{LINTS_WARN_MARK}"))
}

/// Forget the stamp: the output is not a finished build (deferred lint errors), so the next build starts over.
pub fn remove_compiler_stamp(output: &Path) {
    let _ = std::fs::remove_file(output.join(".wj-compiler-stamp"));
}

pub fn write_compiler_stamp(output: &Path) -> std::io::Result<()> {
    let stamp_path = output.join(".wj-compiler-stamp");
    let mark = if lints_warn_only() { LINTS_WARN_MARK } else { "" };
    std::fs::write(&stamp_path, format!("{}{mark}\n", compiler_build_identity()))
}

pub fn dep_metadata_epoch(dep_roots: &[std::path::PathBuf]) -> u64 {
    let mut max_mtime = SystemTime::UNIX_EPOCH;
    for dep_path in dep_roots {
        if let Ok(meta) = std::fs::metadata(dep_path) {
            if let Ok(mtime) = meta.modified() {
                if mtime > max_mtime {
                    max_mtime = mtime;
                }
            }
        }
    }
    let mut hasher = DefaultHasher::new();
    max_mtime.hash(&mut hasher);
    hasher.finish()
}

pub fn compute_fingerprint(source: &str, dep_roots: &[std::path::PathBuf]) -> SourceFingerprint {
    SourceFingerprint {
        content_hash: hash_source(source),
        compiler_version: compiler_build_identity(),
        dep_metadata_epoch: dep_metadata_epoch(dep_roots),
        output_hash: 0,
    }
}

/// Like [`compute_fingerprint`] but records the generated Rust hash for stale-output detection.
pub fn compute_fingerprint_with_output(
    source: &str,
    dep_roots: &[std::path::PathBuf],
    output: &str,
) -> SourceFingerprint {
    SourceFingerprint {
        content_hash: hash_source(source),
        compiler_version: compiler_build_identity(),
        dep_metadata_epoch: dep_metadata_epoch(dep_roots),
        output_hash: hash_output(output),
    }
}

/// Like [`compute_fingerprint`] but pins `dep_metadata_epoch` for the duration of one build.
/// Prevents flaky stale-output checks when parallel tests mutate dependency trees mid-build.
pub fn compute_fingerprint_with_dep_epoch(source: &str, dep_epoch: u64) -> SourceFingerprint {
    SourceFingerprint {
        content_hash: hash_source(source),
        compiler_version: compiler_build_identity(),
        dep_metadata_epoch: dep_epoch,
        output_hash: 0,
    }
}

pub fn compute_fingerprint_with_dep_epoch_and_output(
    source: &str,
    dep_epoch: u64,
    output: &str,
) -> SourceFingerprint {
    SourceFingerprint {
        content_hash: hash_source(source),
        compiler_version: compiler_build_identity(),
        dep_metadata_epoch: dep_epoch,
        output_hash: hash_output(output),
    }
}

/// `cache_root`: the shared cache root (manifest-less trees keep their `.wj.meta` entries under it).
pub fn fingerprint_matches_cached(
    source: &str,
    source_path: &Path,
    cache_root: &Path,
    dep_roots: &[std::path::PathBuf],
) -> bool {
    fingerprint_matches(source_path, cache_root, &compute_fingerprint(source, dep_roots))
}

pub fn fingerprint_matches_cached_with_dep_epoch(
    source: &str,
    source_path: &Path,
    cache_root: &Path,
    dep_epoch: u64,
) -> bool {
    fingerprint_matches(
        source_path,
        cache_root,
        &compute_fingerprint_with_dep_epoch(source, dep_epoch),
    )
}

fn fingerprint_matches(source_path: &Path, cache_root: &Path, current: &SourceFingerprint) -> bool {
    let meta_path = crate::metadata::meta_cache_path(source_path, cache_root);
    let Ok(content) = std::fs::read_to_string(&meta_path) else {
        return false;
    };
    let Ok(meta) = serde_json::from_str::<crate::metadata::ModuleMetadata>(&content) else {
        return false;
    };
    meta.analysis_fingerprint.as_ref().is_some_and(|cached| {
        cached.content_hash == current.content_hash
            && cached.compiler_version == current.compiler_version
            && cached.dep_metadata_epoch == current.dep_metadata_epoch
    })
}

fn output_hash_matches(output_path: &Path, cached_output_hash: u64) -> bool {
    if cached_output_hash == 0 {
        return true;
    }
    let Ok(content) = std::fs::read_to_string(output_path) else {
        return false;
    };
    hash_output(&content) == cached_output_hash
}

fn cached_output_hash(source_path: &Path, cache_root: &Path) -> Option<u64> {
    let meta_path = crate::metadata::meta_cache_path(source_path, cache_root);
    let content = std::fs::read_to_string(&meta_path).ok()?;
    let meta = serde_json::from_str::<crate::metadata::ModuleMetadata>(&content).ok()?;
    meta.analysis_fingerprint.map(|fp| fp.output_hash)
}

fn is_output_mtime_fresh(source: &Path, output: &Path) -> bool {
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

/// Authoritative codegen skip check (content fingerprint + mtime sanity).
pub fn is_codegen_cache_valid(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    cache_root: &Path,
    dep_roots: &[std::path::PathBuf],
) -> bool {
    if !output_path.exists() {
        return false;
    }
    if !fingerprint_matches_cached(source, source_path, cache_root, dep_roots) {
        return false;
    }
    match cached_output_hash(source_path, cache_root) {
        Some(h) if h != 0 => output_hash_matches(output_path, h),
        _ => is_output_mtime_fresh(source_path, output_path),
    }
}

/// Like [`is_codegen_cache_valid`] but uses a dep-metadata epoch snapshot from build start.
pub fn is_codegen_cache_valid_with_dep_epoch(
    source: &str,
    source_path: &Path,
    output_path: &Path,
    cache_root: &Path,
    dep_epoch: u64,
) -> bool {
    if !output_path.exists() {
        return false;
    }
    if !fingerprint_matches_cached_with_dep_epoch(source, source_path, cache_root, dep_epoch) {
        return false;
    }
    match cached_output_hash(source_path, cache_root) {
        Some(h) if h != 0 => output_hash_matches(output_path, h),
        _ => is_output_mtime_fresh(source_path, output_path),
    }
}

impl From<SourceFingerprint> for crate::metadata::AnalysisFingerprint {
    fn from(fp: SourceFingerprint) -> Self {
        crate::metadata::AnalysisFingerprint {
            content_hash: fp.content_hash,
            compiler_version: fp.compiler_version,
            dep_metadata_epoch: fp.dep_metadata_epoch,
            output_hash: fp.output_hash,
        }
    }
}
