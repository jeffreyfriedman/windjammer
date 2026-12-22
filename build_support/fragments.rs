//! One-file-per-entry registries: the shared loader (see `registry/README.md`).
//!
//! A registry is a directory with one file per entry; the file stem names the entry. Adding an entry creates a file
//! and edits no shared list, so two branches that each add an entry never conflict. Included by `build.rs` (the
//! compiled registries are assembled into `OUT_DIR` at build time), by `tools/docs_truth` and by the tests (same
//! source, no copy). Every registry goes through [`list`], so the naming rules and the duplicate checks are the same
//! everywhere:
//!
//! * a stem is ASCII letters, digits, `_` and `-` (portable on every file system and shell);
//! * no two stems in a directory differ only by case (they would collide on macOS and Windows);
//! * every file has the registry's extension, apart from a `README.md` that documents the directory;
//! * entries come back sorted by stem (byte order), so the assembled table never depends on directory order;
//! * a problem names its file relative to the repository root with forward slashes ([`repo_path`]), on every OS.
//!
//! The registry checks that each entry's own id matches its stem ([`slug`] for free-text ids), which makes a
//! duplicate id impossible to commit: two entries with one id would need one file name.

use std::path::{Path, PathBuf};

/// One entry file (or, from [`groups`], one group directory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment {
    pub stem: String,
    pub path: PathBuf,
    /// `path` as [`repo_path`] spells it: what messages print, and what [`list`] takes for a group.
    pub name: String,
}

/// `path` relative to the repository `root`, with forward slashes on every OS. Either side may be spelled the way
/// Windows canonicalizes a path (`\\?\C:\repo`). A path outside `root` stays absolute.
pub fn repo_path(root: &Path, path: &Path) -> String {
    let plain = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        match (s.strip_prefix("//?/UNC/"), s.strip_prefix("//?/")) {
            (Some(share), _) => format!("//{share}"),
            (None, Some(drive)) => drive.to_string(),
            (None, None) => s,
        }
    };
    let (root, path) = (plain(root), plain(path));
    let inside = path.strip_prefix(root.trim_end_matches('/')).and_then(|p| p.strip_prefix('/'));
    inside.map_or(path.clone(), String::from)
}

/// Longest stem [`slug`] produces (keeps paths well under the Windows path limit).
pub const SLUG_MAX: usize = 80;

/// The file stem for a free-text id: lowercase ASCII letters and digits, every other run of characters one `-`,
/// at most [`SLUG_MAX`] characters (cut at a `-` when there is one in the last quarter).
pub fn slug(id: &str) -> String {
    let mut s = String::new();
    for c in id.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    if s.len() > SLUG_MAX {
        let cut = s[..SLUG_MAX].rfind('-').filter(|&i| i > SLUG_MAX * 3 / 4).unwrap_or(SLUG_MAX);
        s.truncate(cut);
    }
    s.trim_end_matches('-').to_string()
}

/// Is `stem` a valid entry name? Windows device names (`con`, `nul`, `com1`, ...) are refused in any case: Windows
/// cannot create such a file, with or without an extension.
pub fn valid_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    let device = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || ((lower.starts_with("com") || lower.starts_with("lpt")) && lower.len() == 4 && lower.as_bytes()[3].is_ascii_digit());
    !stem.is_empty() && !device && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The entry files of registry `dir` (relative to the repository `root`) with extension `ext` (`"rs"`, `"toml"`,
/// `"md"`, or `""` for files without one), sorted by stem. A missing directory is an empty registry. Every problem is
/// reported, not just the first.
pub fn list(root: &Path, dir: &str, ext: &str) -> Result<Vec<Fragment>, Vec<String>> {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else { return Ok(out) };
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name == "README.md" || name == ".DS_Store" {
            continue;
        }
        let shown = repo_path(root, &path);
        if path.is_dir() {
            problems.push(format!("{shown}: a registry holds entry files only, not directories"));
            continue;
        }
        let stem = if ext.is_empty() {
            Some(name.as_str()).filter(|n| !n.contains('.'))
        } else {
            name.strip_suffix(&format!(".{ext}"))
        };
        match stem {
            Some(s) if valid_stem(s) => out.push(Fragment { stem: s.to_string(), path, name: shown }),
            Some(_) => problems.push(format!("{shown}: an entry name is ASCII letters, digits, `_` and `-`, and not a Windows device name")),
            None if ext.is_empty() => problems.push(format!("{shown}: entries of this registry have no extension")),
            None => problems.push(format!("{shown}: entries of this registry are `.{ext}` files")),
        }
    }
    out.sort_by(|a, b| a.stem.cmp(&b.stem));
    problems.extend(case_collisions(&out));
    if problems.is_empty() {
        Ok(out)
    } else {
        problems.sort();
        Err(problems)
    }
}

/// The group subdirectories of a grouped registry (`tests/promises/<group>/`), sorted. Loose files other than
/// `README.md` are reported: in a grouped registry every entry belongs to a group.
pub fn groups(root: &Path, dir: &str) -> Result<Vec<Fragment>, Vec<String>> {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else { return Ok(out) };
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name == "README.md" || name == ".DS_Store" {
            continue;
        }
        let shown = repo_path(root, &path);
        if !path.is_dir() {
            problems.push(format!("{shown}: entries live in a group directory (`<group>/<entry>`), not loose here"));
        } else if valid_stem(&name) {
            out.push(Fragment { stem: name, path, name: shown });
        } else {
            problems.push(format!("{shown}: a group name is ASCII letters, digits, `_` and `-`"));
        }
    }
    out.sort_by(|a, b| a.stem.cmp(&b.stem));
    problems.extend(case_collisions(&out));
    if problems.is_empty() {
        Ok(out)
    } else {
        problems.sort();
        Err(problems)
    }
}

/// Stems equal up to ASCII case (one file on a case-insensitive file system).
fn case_collisions(sorted: &[Fragment]) -> Vec<String> {
    let mut seen = std::collections::BTreeMap::new();
    let mut out = Vec::new();
    for f in sorted {
        if let Some(prev) = seen.insert(f.stem.to_ascii_lowercase(), &f.name) {
            out.push(format!("{prev} and {}: names differ only by case (one file on macOS and Windows)", f.name));
        }
    }
    out
}

/// Report `(id, stem)` pairs whose stem is not `expected(id)`, and ids that occur twice (the registry's own check
/// that an entry's id names its file). `expected` is the identity for code-like ids and [`slug`] for free text.
pub fn check_ids(entries: &[(String, &Fragment)], expected: impl Fn(&str) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeMap::new();
    for (id, f) in entries {
        let want = expected(id);
        if want != f.stem {
            out.push(format!("{}: entry {id:?} belongs in `{want}` (the file name is the entry's id)", f.name));
        }
        if let Some(prev) = seen.insert(id.clone(), &f.name) {
            out.push(format!("{prev} and {}: duplicate id {id:?}", f.name));
        }
    }
    out
}

/// Concatenate the entries' text in stem order (for registries whose entries are fragments of one format, such as
/// TOML tables). Each entry ends with exactly one newline; entries are separated by one blank line.
pub fn concat(frags: &[Fragment]) -> Result<String, String> {
    let mut out = String::new();
    for f in frags {
        let t = std::fs::read_to_string(&f.path).map_err(|e| format!("{}: {e}", f.name))?;
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(t.trim_end());
        out.push('\n');
    }
    Ok(out)
}

/// Write `text` as entry `stem` of registry `dir` of the repository `root` (creating the directory). Refuses to
/// overwrite a different entry.
pub fn write_entry(root: &Path, dir: &str, stem: &str, ext: &str, text: &str) -> Result<PathBuf, String> {
    if !valid_stem(stem) {
        return Err(format!("{stem:?}: not a valid entry name"));
    }
    std::fs::create_dir_all(root.join(dir)).map_err(|e| format!("{dir}: {e}"))?;
    let name = if ext.is_empty() { stem.to_string() } else { format!("{stem}.{ext}") };
    let path = root.join(dir).join(&name);
    if let Ok(old) = std::fs::read_to_string(&path) {
        if old != text {
            return Err(format!("{dir}/{name}: already holds a different entry"));
        }
    }
    std::fs::write(&path, text).map_err(|e| format!("{dir}/{name}: {e}"))?;
    Ok(path)
}
