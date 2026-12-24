//! The operating-system arms of `Grant`'s descriptor-based file operations (`docs/design/platform-boundary.md`).
//!
//! `grant.rs` calls these by name; each is defined once per OS with one signature. Unix decides on descriptors
//! (`fdio`); other platforms decide by name and let the caller do the operation (`Ok(None)`).

use super::*;

#[cfg(unix)]
use super::super::fdio;

#[cfg(unix)]
pub(super) fn path_of_open_file(f: &std::fs::File) -> Option<PathBuf> {
    fdio::path_of_open_file(f)
}

#[cfg(not(unix))]
pub(super) fn path_of_open_file(f: &std::fs::File) -> Option<PathBuf> {
    let _ = f;
    None
}

#[cfg(unix)]
pub(super) fn checked_parent<T>(g: &Grant, res: &str, follow_last: bool, op: &mut dyn FnMut(&fdio::Parent) -> std::io::Result<T>) -> Result<Option<T>, OpenError> {
    use std::sync::atomic::Ordering::Relaxed;
    if device_effect(&EffectKind::FsWrite, res).is_some() {
        g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
        return Ok(None);
    }
    let mut lex = m::lexical_abs(res, &Grant::base_for(res));
    for _ in 0..40 {
        let parent = match fdio::open_parent(&lex) {
            Ok(p) => p,
            // the parent cannot be opened (missing, not a directory): the name decides, then the caller sees the error
            Err(e) => {
                g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
                return Err(OpenError::Io(e));
            }
        };
        let target = parent.canon.join(&parent.name);
        g.check_with(&EffectKind::FsWrite, Some(res), Some(target.clone())).map_err(OpenError::Denied)?;
        // like any granted write: what a path means may change from here on
        GENERATION.fetch_add(1, Relaxed);
        match op(&parent) {
            Ok(v) => return Ok(Some(v)),
            Err(e) if follow_last && fdio::is_symlink_loop(&e) => {
                let link = std::fs::read_link(&target).map_err(OpenError::Io)?;
                lex = m::lexical_abs(&link.to_string_lossy(), &parent.canon);
            }
            Err(e) => return Err(OpenError::Io(e)),
        }
    }
    Err(OpenError::Io(std::io::Error::from_raw_os_error(libc::ELOOP)))
}

#[cfg(unix)]
pub(super) fn open_write(g: &Grant, res: &str, append: bool) -> Result<Option<std::fs::File>, OpenError> {
        checked_parent(g, res, true, &mut |p| fdio::open_for_write(p, append))
}

#[cfg(not(unix))]
pub(super) fn open_write(g: &Grant, res: &str, append: bool) -> Result<Option<std::fs::File>, OpenError> {
        let _ = append;
        g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
        Ok(None)
}

#[cfg(unix)]
pub(super) fn entry_op(g: &Grant, res: &str, op: EntryOp) -> Result<Option<()>, OpenError> {
        checked_parent(g, res, false, &mut |p| match op {
            EntryOp::MakeDir => fdio::make_dir(p),
            EntryOp::RemoveFile => fdio::unlink(p, false),
            EntryOp::RemoveDir => fdio::unlink(p, true),
        })
}

#[cfg(not(unix))]
pub(super) fn entry_op(g: &Grant, res: &str, op: EntryOp) -> Result<Option<()>, OpenError> {
        let _ = op;
        g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
        Ok(None)
}

#[cfg(unix)]
pub(super) fn rename_op(g: &Grant, from: &str, to: &str) -> Result<Option<()>, OpenError> {
        use std::sync::atomic::Ordering::Relaxed;
        if device_effect(&EffectKind::FsWrite, from).is_some() || device_effect(&EffectKind::FsWrite, to).is_some() {
            g.check(&EffectKind::FsWrite, Some(from)).map_err(OpenError::Denied)?;
            g.check(&EffectKind::FsWrite, Some(to)).map_err(OpenError::Denied)?;
            return Ok(None);
        }
        let mut parents = Vec::new();
        for res in [from, to] {
            let lex = m::lexical_abs(res, &Grant::base_for(res));
            match fdio::open_parent(&lex) {
                Ok(p) => {
                    g.check_with(&EffectKind::FsWrite, Some(res), Some(p.canon.join(&p.name))).map_err(OpenError::Denied)?;
                    parents.push(p);
                }
                Err(e) => {
                    g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
                    return Err(OpenError::Io(e));
                }
            }
        }
        GENERATION.fetch_add(1, Relaxed);
        fdio::rename_at(&parents[0], &parents[1]).map(Some).map_err(OpenError::Io)
}

#[cfg(not(unix))]
pub(super) fn rename_op(g: &Grant, from: &str, to: &str) -> Result<Option<()>, OpenError> {
        g.check(&EffectKind::FsWrite, Some(from)).map_err(OpenError::Denied)?;
        g.check(&EffectKind::FsWrite, Some(to)).map_err(OpenError::Denied)?;
        Ok(None)
}

#[cfg(unix)]
pub(super) fn dir_all_op(g: &Grant, res: &str, op: DirAllOp) -> Result<Option<()>, OpenError> {
        use std::sync::atomic::Ordering::Relaxed;
        if let DirAllOp::Remove = op {
            return checked_parent(g, res, false, &mut |p| fdio::remove_tree(p));
        }
        if device_effect(&EffectKind::FsWrite, res).is_some() {
            g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
            return Ok(None);
        }
        g.check_with(&EffectKind::FsWrite, Some(res), None).map_err(OpenError::Denied)?;
        let lex = m::lexical_abs(res, &Grant::base_for(res));
        let mut cur = std::fs::File::open("/").map_err(OpenError::Io)?;
        let mut cur_canon = path_of_open_file(&cur).unwrap_or_else(|| PathBuf::from("/"));
        for comp in lex.components() {
            let std::path::Component::Normal(name) = comp else { continue };
            match fdio::open_dir_at(&cur, name) {
                Ok(next) => cur = next,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    g.check_with(&EffectKind::FsWrite, Some(res), Some(cur_canon.join(name))).map_err(OpenError::Denied)?;
                    GENERATION.fetch_add(1, Relaxed);
                    match fdio::make_dir_at(&cur, name) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(OpenError::Io(e)),
                    }
                    cur = fdio::open_dir_at(&cur, name).map_err(OpenError::Io)?;
                }
                Err(e) => return Err(OpenError::Io(e)),
            }
            cur_canon = path_of_open_file(&cur).ok_or_else(|| OpenError::Io(std::io::Error::new(std::io::ErrorKind::Unsupported, "cannot name an open directory")))?;
        }
        g.check_with(&EffectKind::FsWrite, Some(res), Some(cur_canon)).map_err(OpenError::Denied)?;
        Ok(Some(()))
}

#[cfg(not(unix))]
pub(super) fn dir_all_op(g: &Grant, res: &str, op: DirAllOp) -> Result<Option<()>, OpenError> {
        let _ = op;
        g.check(&EffectKind::FsWrite, Some(res)).map_err(OpenError::Denied)?;
        Ok(None)
}
