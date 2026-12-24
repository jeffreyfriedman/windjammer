//! Runtime assets (`std/`, `stdlib_meta/`, the `windjammer-runtime` crate) baked into
//! the `wj` binary by `build.rs`, and materialized on demand into a versioned cache dir.
//!
//! An installed `wj` must behave identically in every working directory and must not
//! depend on the compiler source tree it was built from. Nothing at runtime may locate
//! these assets through `CARGO_MANIFEST_DIR` or the current directory.

use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/embedded_assets_generated.rs"));

/// Fingerprint of the baked-in trees the runtime signature scan reads (the runtime crate and `std/`).
pub fn scan_inputs_fingerprint() -> String {
    format!("{RUNTIME_CRATE_HASH:016x}{STD_WJ_HASH:016x}")
}

/// Which embedded tree to materialize.
#[derive(Clone, Copy)]
pub enum Asset {
    StdlibMeta,
    StdWj,
    RuntimeCrate,
}

impl Asset {
    fn table(self) -> &'static [(&'static str, &'static [u8])] {
        match self {
            Asset::StdlibMeta => STDLIB_META,
            Asset::StdWj => STD_WJ,
            Asset::RuntimeCrate => RUNTIME_CRATE,
        }
    }

    fn hash(self) -> u64 {
        match self {
            Asset::StdlibMeta => STDLIB_META_HASH,
            Asset::StdWj => STD_WJ_HASH,
            Asset::RuntimeCrate => RUNTIME_CRATE_HASH,
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Asset::StdlibMeta => "stdlib_meta",
            Asset::StdWj => "std",
            Asset::RuntimeCrate => "windjammer-runtime",
        }
    }
}

/// Default cache root: the OS temp dir (never the cwd or the build checkout). Drivers that want a
/// persistent root (the compiled runtime lives next to its build artifacts and must survive OS temp
/// purges) call [`materialize_in`]. If the dir is unwritable, materializing falls back to a private
/// per-process dir.
fn cache_root() -> PathBuf {
    std::env::temp_dir().join(SHARED_CACHE_DIR)
}

/// Name of the shared cache under the OS temp dir. Many `wj` processes read it at once, so the
/// stale-scratch janitor must never treat it as scratch.
pub const SHARED_CACHE_DIR: &str = "wj-embedded";

/// The manifests of the runtime crate and of `windjammer-shared` inside it inherit `version`/`authors`/`license` from the
/// compiler workspace; a standalone copy needs them spelled out.
fn standalone_manifest(src: &str) -> String {
    let version = env!("CARGO_PKG_VERSION");
    src.lines()
        .map(|l| match l.trim() {
            "version.workspace = true" => format!("version = \"{version}\""),
            "authors.workspace = true" => "authors = [\"Windjammer Contributors\"]".to_string(),
            "license.workspace = true" => "license = \"MIT OR Apache-2.0\"".to_string(),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The manifests of the embedded runtime crate, relative to it.
const RUNTIME_MANIFESTS: [&str; 2] = ["Cargo.toml", "shared/Cargo.toml"];

/// Make a copy of the runtime crate at `dir` (from the embedded tree or from a checkout) a package outside any workspace.
pub(crate) fn make_runtime_copy_standalone(dir: &Path) -> std::io::Result<()> {
    for manifest in RUNTIME_MANIFESTS.map(|rel| dir.join(rel)).iter().filter(|m| m.is_file()) {
        std::fs::write(manifest, standalone_manifest(&std::fs::read_to_string(manifest)?))?;
    }
    Ok(())
}

fn write_tree(asset: Asset, dest: &Path) -> std::io::Result<()> {
    for (rel, bytes) in asset.table() {
        let out = dest.join(rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if matches!(asset, Asset::RuntimeCrate) && RUNTIME_MANIFESTS.contains(rel) {
            let text = String::from_utf8_lossy(bytes);
            std::fs::write(&out, standalone_manifest(&text))?;
        } else {
            std::fs::write(&out, bytes)?;
        }
    }
    Ok(())
}

/// The files of an embedded tree as `(path relative to the tree, bytes)`, straight from the binary: no directory is
/// materialized, so this works where there is no file system (the browser playground, ADR-0034) and is the one source
/// the materialized copy is written from.
pub fn files(asset: Asset) -> &'static [(&'static str, &'static [u8])] {
    asset.table()
}

/// One embedded file as text (`rel` is relative to the tree, with `/` separators).
pub fn text(asset: Asset, rel: &str) -> Option<&'static str> {
    asset.table().iter().find(|(p, _)| *p == rel).and_then(|(_, b)| std::str::from_utf8(b).ok())
}

/// Number of files in the embedded tree.
pub fn file_count(asset: Asset) -> usize {
    asset.table().len()
}

/// Write the embedded tree for `asset` into `dest` (created if needed).
pub fn write_to(asset: Asset, dest: &Path) -> std::io::Result<()> {
    write_tree(asset, dest)
}

/// Cache directory name for a materialized asset. The content hash is part of the name, so any
/// edit to the embedded tree (for example a runtime source change) lands in a fresh directory
/// and therefore a fresh cargo fingerprint: a stale pre-built runtime cannot be reused.
fn cache_dir_name(slug: &str, version: &str, hash: u64) -> String {
    format!("{slug}-{version}-{hash:016x}")
}

/// FNV-1a over `path NUL bytes` for every file, the same function `build.rs` bakes in as `*_HASH`.
fn content_hash(table: &[(&str, &[u8])]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for (rel, bytes) in table {
        for b in rel.bytes().chain([0u8]).chain(bytes.iter().copied()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

/// Materialize `asset` and return its directory. Idempotent and safe under concurrent
/// `wj` processes (write to a private temp sibling, then rename into place).
pub fn materialize(asset: Asset) -> std::io::Result<PathBuf> {
    no_file_system()?;
    materialize_in(asset, &cache_root())
}

/// The browser playground (ADR-0034) has no file system to materialize into (and std panics on `temp_dir` there).
fn no_file_system() -> std::io::Result<()> {
    if cfg!(target_arch = "wasm32") {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no file system on wasm32"));
    }
    Ok(())
}

/// [`materialize`] under an explicit cache root.
pub fn materialize_in(asset: Asset, root: &Path) -> std::io::Result<PathBuf> {
    no_file_system()?;
    let dir = root.join(cache_dir_name(asset.slug(), env!("CARGO_PKG_VERSION"), asset.hash()));
    if dir.join(".complete").is_file() {
        return Ok(dir);
    }
    if try_populate(asset, &dir).is_ok() && dir.join(".complete").is_file() {
        return Ok(dir);
    }
    // Shared temp dir unusable (e.g. owned by another user): private per-process copy.
    let private = std::env::temp_dir()
        .join(format!("wj-embedded-{}", std::process::id()))
        .join(format!("{}-{:016x}", asset.slug(), asset.hash()));
    try_populate(asset, &private)?;
    Ok(private)
}

/// A name no other writer uses at the same moment: process id plus thread id, so two threads of
/// one process (the interpreter runs many in parallel) never share a staging dir. One thread runs
/// one populate at a time, and each removes its own staging dir before returning.
fn private_sibling(dir: &Path, kind: &str) -> PathBuf {
    let thread: String = format!("{:?}", std::thread::current().id()).chars().filter(char::is_ascii_digit).collect();
    dir.with_extension(format!("{kind}{}-{thread}", std::process::id()))
}

/// Writers stage a whole tree, mark it `.complete`, then rename it into place in one step, so a
/// directory at the final name is always complete and is never deleted: another caller may be
/// reading it. Only a leftover without the marker (an older `wj` that wrote in place, or a crash
/// of one) is moved aside, and only after the move shows it was still incomplete.
fn try_populate(asset: Asset, dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.parent().unwrap_or(Path::new(".")))?;
    let tmp = private_sibling(dir, "tmp");
    let _ = std::fs::remove_dir_all(&tmp); // ours alone: a crashed run with a reused pid may have left it
    write_tree(asset, &tmp)?;
    std::fs::write(tmp.join(".complete"), b"")?;
    for _ in 0..2 {
        if dir.join(".complete").is_file() || std::fs::rename(&tmp, dir).is_ok() {
            break;
        }
        if dir.exists() && !dir.join(".complete").is_file() {
            set_aside_incomplete(dir);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if dir.join(".complete").is_file() {
        Ok(())
    } else {
        Err(std::io::Error::other("embedded asset cache is unwritable"))
    }
}

fn set_aside_incomplete(dir: &Path) {
    let aside = private_sibling(dir, "stale");
    if std::fs::rename(dir, &aside).is_err() {
        return;
    }
    if aside.join(".complete").is_file() {
        // A writer finished between our check and the move: put its tree back, or keep the one
        // that took the name meanwhile.
        if std::fs::rename(&aside, dir).is_ok() {
            return;
        }
    }
    let _ = std::fs::remove_dir_all(&aside);
}

/// Like [`materialize`], but `None` (with a warning on stderr) when the cache is unwritable.
pub fn materialize_or_warn(asset: Asset) -> Option<PathBuf> {
    match materialize(asset) {
        Ok(p) => Some(p),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => None,
        Err(e) => {
            crate::neprintln!("warning: cannot materialize embedded {}: {e}", asset.slug());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_mirror_source_trees() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(STDLIB_META.iter().any(|(p, _)| *p == "string.wj.meta"));
        assert!(STD_WJ.iter().any(|(p, _)| p.ends_with(".wj")));
        assert!(RUNTIME_CRATE.iter().any(|(p, _)| *p == "Cargo.toml"));
        assert!(RUNTIME_CRATE.iter().any(|(p, _)| *p == "src/lib.rs"));
        let on_disk = std::fs::read_dir(root.join("stdlib_meta")).unwrap().count();
        assert_eq!(STDLIB_META.len(), on_disk, "stdlib_meta table out of sync");
    }

    #[test]
    fn runtime_manifest_is_standalone() {
        let dir = materialize(Asset::RuntimeCrate).unwrap();
        let m = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        assert!(
            !m.contains(".workspace"),
            "workspace inheritance leaked:\n{m}"
        );
        assert!(m.contains("name = \"windjammer-runtime\""));
        assert!(dir.join("src/lib.rs").is_file());
        // the crate it shares with the compiler comes with it
        let shared = std::fs::read_to_string(dir.join("shared/Cargo.toml")).unwrap();
        assert!(shared.contains("name = \"windjammer-shared\"") && !shared.contains(".workspace"), "{shared}");
        assert!(dir.join("shared/src/lib.rs").is_file());
    }
}

#[cfg(test)]
mod cache_key_tests {
    use super::*;

    /// The property the shared pre-built runtime cache depends on: a different content hash must
    /// give a different cache directory.
    fn key_invalidates(key: fn(&str, &str, u64) -> String) -> bool {
        key("windjammer-runtime", "0.50.0", 1) != key("windjammer-runtime", "0.50.0", 2)
    }

    #[test]
    fn runtime_edit_changes_the_cache_directory() {
        assert!(key_invalidates(cache_dir_name));
    }

    /// Mutation check: a key that drops the content hash (the bug this gate guards against) must
    /// be caught by the same property.
    #[test]
    fn mutant_key_without_hash_is_detected() {
        fn mutant(slug: &str, version: &str, _hash: u64) -> String {
            format!("{slug}-{version}")
        }
        assert!(!key_invalidates(mutant));
    }

    #[test]
    fn editing_one_byte_changes_the_content_hash() {
        let a: &[(&str, &[u8])] = &[("src/lib.rs", b"pub fn f() -> u8 { 1 }")];
        let b: &[(&str, &[u8])] = &[("src/lib.rs", b"pub fn f() -> u8 { 2 }")];
        assert_ne!(content_hash(a), content_hash(b));
    }

    #[test]
    fn baked_hashes_match_the_runtime_hash_function() {
        assert_eq!(content_hash(RUNTIME_CRATE), RUNTIME_CRATE_HASH);
        assert_eq!(content_hash(STD_WJ), STD_WJ_HASH);
    }
}
