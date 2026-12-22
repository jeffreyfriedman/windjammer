//! The module path of each file of a program that is checked from one file: where the interpreter and a compiled build
//! of that file put it (`module_system::script_modules`), so a name means the same thing to the checks.

use crate::module_system::{project, script_modules};
use crate::parser::{Item, Program};
use std::path::{Path, PathBuf};

struct Placed<'p> {
    index: usize,
    program: &'p Program<'static>,
}

impl script_modules::Walked for Placed<'_> {
    fn items(&self) -> &[Item<'_>] {
        &self.program.items
    }
}

/// The module path of every one of `files` (the program checked at the file `root`), in order; `None` when `root` is not a
/// file (a directory's modules are placed by its source root).
pub(super) fn module_paths(root: &Path, files: &[(&Path, &Program<'static>)]) -> Option<Vec<Vec<String>>> {
    if !root.is_file() {
        return None;
    }
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let known: Vec<PathBuf> = files.iter().map(|(f, _)| canon(f)).collect();
    let at = |file: &Path| {
        let file = canon(file);
        known.iter().position(|k| *k == file)
    };
    let start = script_modules::start_of(root, || at(root).is_some_and(|i| script_modules::declares_main(&files[i].1.items)));
    let mut out: Vec<Option<Vec<String>>> = vec![None; files.len()];
    // the whole source tree of a crate root is placed by its source root, reached or not
    if project::is_crate_root_entry(root) {
        if let Some(i) = at(root) {
            out[i] = Some(Vec::new());
        }
    } else {
        let walked: Result<_, std::convert::Infallible> = script_modules::walk(root, &start, script_modules::Reach::Build, &crate::module_system::fs_memo::FsMemo::new(), |s| {
            Ok(at(&s.file).map(|index| Placed { index, program: files[index].1 }))
        });
        let Ok(walked) = walked;
        for (source, p) in walked {
            out[p.index].get_or_insert(source.module_path);
        }
    }
    Some(out.into_iter().zip(files).map(|(p, (f, _))| p.unwrap_or_else(|| script_modules::path_under(&start.roots, f))).collect())
}
