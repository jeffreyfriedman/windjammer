//! Where the journaled steps of a `durable fn` are (ADR-0021 E4): the interpreter runs the program and journals the calls at
//! these positions. Computed with the same front end as `wj check`, so the interpreter itself never imports `check`.

use crate::module_system::fs_memo::FsMemo;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One journaled step: file, line, column.
pub type Site = (PathBuf, usize, usize);

/// The positions of the journaled steps of the program rooted at `entry` (empty when it has no `durable fn`).
pub fn discover(entry: &Path) -> Result<Vec<Site>, String> {
    discover_split(entry).map(|(all, _)| all)
}

/// The step positions, and among them the ones whose call only reads (a compiled build journals those lazily).
pub fn discover_split(entry: &Path) -> Result<(Vec<Site>, Vec<Site>), String> {
    SitesCache::default().split(entry)
}

/// `discover` for the many entries of one run (`wj test` over a directory: every test file): the files each entry
/// reaches are walked and read once for the run ([`FsMemo`]), and each project is analyzed once, however many of its
/// files ask (t-908260: a fresh walk per test file made the run quadratic in the project's size).
#[derive(Default)]
pub struct SitesCache {
    /// Its counts are the file system work of the run (read by `check::test_api::sites_cache_work`).
    pub(super) fs: FsMemo,
    analyzed: HashMap<PathBuf, (Vec<Site>, Vec<Site>)>,
    /// Projects analyzed (`analyze_project` runs): one per project with a `durable fn`, however many of its files
    /// asked (gate: tests/durable_sites_cache_test.rs).
    pub(super) analyses: usize,
}

impl SitesCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// [`discover`] with what this run already learned.
    pub fn discover(&mut self, entry: &Path) -> Result<Vec<Site>, String> {
        self.split(entry).map(|(all, _)| all)
    }

    fn mentions(&self, files: &[PathBuf]) -> bool {
        files.iter().any(|f| self.fs.text(f).is_some_and(|t| t.contains("durable fn")))
    }

    /// [`discover_split`] with what this run already learned.
    pub fn split(&mut self, entry: &Path) -> Result<(Vec<Site>, Vec<Site>), String> {
        use super::effects::{analyze_project, parse_app_inputs};
        // A `durable fn` the program can call is in its own sources: the entry and the modules it loads. Look there first:
        // the manifest found above the entry may be a stray one far up the tree (a `wj.toml` in a shared temp directory
        // made this scan read every `.wj` file below it, 2.5G instructions for a 200-line program, ADR-0038 agent loop).
        let own = super::files::collect_in(entry, &self.fs).map_err(|e| e.to_string())?;
        if !self.mentions(&own) {
            return Ok((Vec::new(), Vec::new()));
        }
        let target = match super::effects::manifest_path(entry) {
            // a relative `wj.toml` has the empty path as its parent: that is the working directory, not a missing path
            Some(m) => match m.parent() {
                Some(p) if p.as_os_str().is_empty() => PathBuf::from("."),
                Some(p) => p.to_path_buf(),
                None => entry.to_path_buf(),
            },
            None => entry.to_path_buf(),
        };
        if let Some(done) = self.analyzed.get(&target) {
            return Ok(done.clone());
        }
        let files = super::files::collect_in(&target, &self.fs).map_err(|e| e.to_string())?;
        let found = if self.mentions(&files) {
            self.analyses += 1;
            let inputs = parse_app_inputs(&target).map_err(|e| e.to_string())?;
            let a = analyze_project(&target, inputs, false);
            let d = crate::ir::effect_facts::durable::analyze(&a.resolved, &a.facts);
            (d.step_sites.into_iter().collect(), d.read_sites.into_iter().collect())
        } else {
            (Vec::new(), Vec::new())
        };
        self.analyzed.insert(target, found.clone());
        Ok(found)
    }
}

#[cfg(test)]
mod local_first_tests {
    use super::*;

    /// A stray `wj.toml` far above the entry, with a `durable fn` somewhere else below it, does not make a program
    /// without one scan or analyze that tree; a `durable fn` in a module the entry loads is still found.
    #[test]
    fn a_durable_fn_outside_the_entrys_directory_is_not_the_programs() {
        let root = std::env::temp_dir().join(format!("wj-durable-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("wj.toml"), "[package]\nname = \"stray\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(root.join("other/elsewhere.wj"), "durable fn step() {\n}\n").unwrap();
        let entry = root.join("app/main.wj");
        std::fs::write(&entry, "fn main() {\n    println(\"hi\")\n}\n").unwrap();
        assert_eq!(discover_split(&entry).unwrap(), (Vec::new(), Vec::new()));
        // a module the entry loads is the program's own source, so its `durable fn` is still looked at
        std::fs::write(root.join("app/jobs.wj"), "durable fn job() {\n}\n").unwrap();
        std::fs::write(&entry, "mod jobs\n\nfn main() {\n    println(\"hi\")\n}\n").unwrap();
        assert!(crate::check::files::collect(&entry).unwrap().iter().any(|f| std::fs::read_to_string(f).unwrap().contains("durable fn")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
