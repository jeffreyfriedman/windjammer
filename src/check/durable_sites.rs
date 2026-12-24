//! Where the journaled steps of a `durable fn` are (ADR-0021 E4): the interpreter runs the program and journals the calls at
//! these positions. Computed with the same front end as `wj check`, so the interpreter itself never imports `check`.

use std::path::{Path, PathBuf};

/// The positions of the journaled steps of the program rooted at `entry` (empty when it has no `durable fn`).
pub fn discover(entry: &Path) -> Result<Vec<(PathBuf, usize, usize)>, String> {
    let program = super::Program::at(entry).map_err(|e| e.to_string())?;
    discover_split(&program, entry).map(|(all, _)| all)
}

/// The step positions of `program`, the program at `entry`, and among them the ones whose call only reads (a
/// compiled build journals those lazily).
#[allow(clippy::type_complexity)]
pub fn discover_split(
    program: &super::Program,
    entry: &Path,
) -> Result<(Vec<(PathBuf, usize, usize)>, Vec<(PathBuf, usize, usize)>), String> {
    use super::effects::analyze_project;
    // A `durable fn` the program can call is in its own sources: the entry and the modules it loads. Look there first:
    // the manifest found above the entry may be a stray one far up the tree (a `wj.toml` in a shared temp directory
    // made this scan read every `.wj` file below it, 2.5G instructions for a 200-line program, ADR-0038 agent loop).
    if !mentions_durable_fn(program) {
        return Ok((Vec::new(), Vec::new()));
    }
    let manifest = super::effects::manifest_path(entry);
    let whole;
    // with a manifest the scan is of the whole project, a parse of its own; without one it is of `program`
    let (target, project) = match manifest.as_deref().and_then(Path::parent) {
        None => (entry, program),
        Some(dir) => {
            // a relative `wj.toml` has the empty path as its parent: that is the working directory, not a missing path
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            };
            whole = super::Program::at(dir).map_err(|e| e.to_string())?;
            (dir, &whole)
        }
    };
    if !mentions_durable_fn(project) {
        return Ok((Vec::new(), Vec::new()));
    }
    let inputs = project.app_inputs().map_err(|e| e.to_string())?;
    let a = analyze_project(target, inputs, false);
    let d = crate::ir::effect_facts::durable::analyze(&a.resolved, &a.facts);
    Ok((d.step_sites.into_iter().collect(), d.read_sites.into_iter().collect()))
}

fn mentions_durable_fn(program: &super::Program) -> bool {
    program
        .sources
        .iter()
        .any(|(_, t)| t.contains("durable fn"))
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
        assert_eq!(
            discover_split(&crate::check::Program::at(&entry).unwrap(), &entry).unwrap(),
            (Vec::new(), Vec::new())
        );
        // a module the entry loads is the program's own source, so its `durable fn` is still looked at
        std::fs::write(root.join("app/jobs.wj"), "durable fn job() {\n}\n").unwrap();
        std::fs::write(&entry, "mod jobs\n\nfn main() {\n    println(\"hi\")\n}\n").unwrap();
        assert!(crate::check::files::collect(&entry).unwrap().iter().any(|f| std::fs::read_to_string(f).unwrap().contains("durable fn")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
